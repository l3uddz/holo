#!/usr/bin/env python3
"""Property-test diff coverage and testing-policy enforcement gate for holo.

Modes:
  default       Run static policy audit + diff-scoped LLVM property-test
                coverage gate (Pass 1 owning crate, Pass 2 consuming crates).
  --audit-only  Run only the static policy audit (property naming/skips/cfg,
                //noprop and //nomutant reasons, .cargo/mutants.toml reasons).
"""

from __future__ import annotations

import argparse
import dataclasses
import fnmatch
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
from typing import Iterable, Sequence

# Minimum meaningful reason pattern after `//noprop:`, `//nomutant:`, or `#`.
REASON_WORD_RE = re.compile(r"[A-Za-z0-9]{2,}")

# Comment patterns applied strictly to real Rust comment tokens.
NOPROP_PREFIX_RE = re.compile(r"^//\s*noprop\b", re.IGNORECASE)
NOPROP_VALID_RE = re.compile(r"^//\s*noprop:\s*(.+)$", re.IGNORECASE)
NOMUTANT_PREFIX_RE = re.compile(r"^//\s*nomutant\b", re.IGNORECASE)
NOMUTANT_VALID_RE = re.compile(
    r"^//\s*nomutant(?::\s+|:[A-Za-z0-9_.-]+\s+)(.+)$",
    re.IGNORECASE,
)
BLOCK_ANNOTATION_RE = re.compile(r"^/\*\s*(?:noprop|nomutant)\b", re.IGNORECASE)

# Unified diff hunk header (`-U0` format).
HUNK_RE = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@")

# TOML exclusion array header supporting bare, double-quoted, or single-quoted keys.
MUTANTS_KEY_RE = re.compile(
    r"""^(?:"(exclude_globs|exclude_re)"|'(exclude_globs|exclude_re)'|(exclude_globs|exclude_re))\s*=\s*\[(.*)$"""
)

# Longest-first Rust integer type suffixes for literal parsing.
RUST_INT_SUFFIXES = (
    "u128", "i128", "usize", "isize",
    "u64", "i64", "u32", "i32", "u16", "i16", "u8", "i8",
)

# Rust keywords that introduce braced items or control-flow blocks.
BRACED_START_KEYWORDS = frozenset(
    {"fn", "impl", "mod", "if", "else", "match", "for", "while", "loop", "unsafe", "async", "const"}
)

TEST_ONLY_CFG_ENV: dict[str, bool] = {
    "test": False,
    'feature="test-hooks"': False,
}

DEBUG_LINUX_CFG_ENV: dict[str, bool] = {
    "debug_assertions": True,
    "unix": True,
    "windows": False,
    'target_os="linux"': True,
    'target_os="windows"': False,
    'target_os="macos"': False,
    'target_family="unix"': True,
    'target_family="windows"': False,
}

GIT_SIMPLE_ESCAPES: dict[str, int] = {
    "a": 0x07,
    "b": 0x08,
    "t": 0x09,
    "n": 0x0A,
    "v": 0x0B,
    "f": 0x0C,
    "r": 0x0D,
    '"': ord('"'),
    "\\": ord("\\"),
}


@dataclasses.dataclass(frozen=True)
class Token:
    """Single lexical token from a Rust source file."""

    kind: str  # "ident", "number", "punct", "comment", "string", "char"
    text: str
    line: int
    col: int
    end_line: int


@dataclasses.dataclass(frozen=True)
class FnSpan:
    """Source span of a Rust function with a body."""

    name: str
    sig_line: int
    body_start_line: int
    body_end_line: int
    has_body_code: bool
    live_prod: bool


@dataclasses.dataclass(frozen=True)
class FileAnalysis:
    """Static analysis result for one Rust source file."""

    rel_path: str
    test_only_lines: frozenset[int]
    compiled_out_lines: frozenset[int]
    code_lines: frozenset[int]
    noprop_exempt_lines: frozenset[int]
    fn_spans: tuple[FnSpan, ...]
    property_test_names: frozenset[str]
    property_violations: tuple[str, ...]
    noprop_violations: tuple[str, ...]
    mutant_violations: tuple[str, ...]

    @property
    def has_proptest(self) -> bool:
        """Return True when this file defines at least one audited property test."""
        return bool(self.property_test_names)


@dataclasses.dataclass(frozen=True)
class MutantsConfigAudit:
    """Parsed `.cargo/mutants.toml` exclusions and policy violations."""

    exclude_globs: tuple[str, ...]
    exclude_re: tuple[str, ...]
    violations: tuple[str, ...]


@dataclasses.dataclass(frozen=True)
class WorkspaceInfo:
    """Workspace package layout and dependency graph from `cargo metadata`."""

    pkg_roots: dict[str, str]
    pkg_deps: dict[str, set[str]]
    pkg_targets: dict[str, tuple[tuple[str, str, str], ...]]


@dataclasses.dataclass(frozen=True)
class CompiledTestTarget:
    """Metadata for one compiled Cargo test executable."""

    pkg: str
    kind: str
    name: str
    rel_src: str
    executable: str


@dataclasses.dataclass(frozen=True)
class CoverageEnv:
    """Shared context for compiling and exporting LLVM property-test coverage."""

    repo_root: pathlib.Path
    ws: WorkspaceInfo
    analyses: dict[str, FileAnalysis]
    llvm_profdata: str
    llvm_cov: str
    profraw_dir: pathlib.Path
    cov_target_dir: pathlib.Path


def has_valid_reason(text: str) -> bool:
    """Return True if `text` contains at least one alphanumeric word of length >= 2."""
    return REASON_WORD_RE.search(text.strip()) is not None


def parse_rust_int_literal(text: str) -> int | None:
    """Parse a Rust integer literal (decimal, 0x, 0o, 0b, underscores, type suffix)."""
    cleaned = text.replace("_", "")
    if not cleaned:
        return None
    for suffix in RUST_INT_SUFFIXES:
        if cleaned.endswith(suffix) and len(cleaned) > len(suffix):
            cleaned = cleaned[: -len(suffix)]
            break
    base = 10
    if cleaned.startswith(("0x", "0X")):
        base, cleaned = 16, cleaned[2:]
    elif cleaned.startswith(("0o", "0O")):
        base, cleaned = 8, cleaned[2:]
    elif cleaned.startswith(("0b", "0B")):
        base, cleaned = 2, cleaned[2:]
    if not cleaned:
        return None
    try:
        return int(cleaned, base)
    except ValueError:
        return None


def _scan_raw_string(source: str, idx: int, line: int, col: int) -> tuple[int, int, int]:
    """Scan a Rust raw string starting at `r`, `br`, or `cr`."""
    n = len(source)
    p = idx + (1 if source[idx] in ("b", "c") else 0) + 1
    hashes = 0
    while p < n and source[p] == "#":
        hashes += 1
        p += 1
    p += 1
    end_line = line
    end_col = col + (p - idx)
    closing = '"' + ("#" * hashes)
    while p < n:
        if source.startswith(closing, p):
            return p + len(closing), end_line, end_col + len(closing)
        ch = source[p]
        p += 1
        if ch == "\n":
            end_line += 1
            end_col = 1
        else:
            end_col += 1
    return p, end_line, end_col


def _is_raw_string_start(source: str, idx: int) -> bool:
    """Return True when `source[idx:]` starts a raw string (`r#*"`, `br#*"`, `cr#*"`)."""
    n = len(source)
    p = idx + (1 if source[idx] in ("b", "c") else 0)
    if p >= n or source[p] != "r":
        return False
    p += 1
    while p < n and source[p] == "#":
        p += 1
    return p < n and source[p] == '"'


def _scan_quoted_string(source: str, idx: int, line: int, col: int) -> tuple[int, int, int]:
    """Scan a quoted string starting at the opening `"`."""
    n = len(source)
    p = idx + 1
    end_line = line
    end_col = col + 1
    while p < n:
        ch = source[p]
        if ch == "\\" and p + 1 < n:
            nxt = source[p + 1]
            p += 2
            if nxt == "\n":
                end_line += 1
                end_col = 1
            else:
                end_col += 2
            continue
        p += 1
        if ch == "\n":
            end_line += 1
            end_col = 1
        else:
            end_col += 1
        if ch == '"':
            return p, end_line, end_col
    return p, end_line, end_col


def _try_scan_char_literal(source: str, idx: int) -> int | None:
    """Return end index if `source[idx:]` is a Rust char/byte literal, else None.

    Lifetimes (`'a`, `'static`) start with `'` without a closing single quote
    for a single character or escape sequence.
    """
    n = len(source)
    p = idx + (1 if source[idx] == "b" else 0)
    if p >= n or source[p] != "'":
        return None
    p += 1
    if p >= n or source[p] in ("'", "\n"):
        return None
    if source[p] == "\\":
        p += 1
        if p >= n:
            return None
        esc = source[p]
        if esc == "u" and p + 1 < n and source[p + 1] == "{":
            close = source.find("}", p + 2)
            return close + 2 if close != -1 and close + 1 < n and source[close + 1] == "'" else None
        if esc == "x" and p + 3 < n and source[p + 3] == "'":
            return p + 4
        return p + 2 if p + 1 < n and source[p + 1] == "'" else None
    return p + 2 if p + 1 < n and source[p + 1] == "'" else None


def _scan_block_comment(source: str, idx: int, line: int, col: int) -> tuple[int, int, int]:
    """Scan a Rust nested block comment starting at `/*`."""
    n = len(source)
    p = idx + 2
    depth = 1
    end_line = line
    end_col = col + 2
    while p < n and depth > 0:
        if source[p] == "/" and p + 1 < n and source[p + 1] == "*":
            depth += 1
            p += 2
            end_col += 2
        elif source[p] == "*" and p + 1 < n and source[p + 1] == "/":
            depth -= 1
            p += 2
            end_col += 2
        else:
            ch = source[p]
            p += 1
            if ch == "\n":
                end_line += 1
                end_col = 1
            else:
                end_col += 1
    return p, end_line, end_col


def _scan_ident_end(source: str, start: int) -> int:
    """Return index past the identifier starting at `start` (supports `r#ident`)."""
    n = len(source)
    p = start + 2 if source.startswith("r#", start) else start + 1
    while p < n and (source[p].isalnum() or source[p] == "_"):
        p += 1
    return p


def _scan_number_end(source: str, start: int) -> int:
    """Return index past a Rust numeric literal starting at `start`."""
    n = len(source)
    p = start + 1
    while p < n and (source[p].isalnum() or source[p] == "_"):
        p += 1
    return p


def tokenize_rust(source: str) -> list[Token]:
    """Tokenize Rust source with accurate comments, strings, numbers, char literals, and delimiters."""
    tokens: list[Token] = []
    n = len(source)
    i = 0
    line = 1
    col = 1

    while i < n:
        ch = source[i]
        if ch == "\n":
            i, line, col = i + 1, line + 1, 1
            continue
        if ch in (" ", "\t", "\r"):
            i, col = i + 1, col + 1
            continue

        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            nl = source.find("\n", i)
            end = n if nl == -1 else nl
            tokens.append(Token("comment", source[i:end], line, col, line))
            i, col = end, col + (end - i)
            continue

        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            end, end_line, end_col = _scan_block_comment(source, i, line, col)
            tokens.append(Token("comment", source[i:end], line, col, end_line))
            i, line, col = end, end_line, end_col
            continue

        if ch in ("r", "b", "c") and _is_raw_string_start(source, i):
            end, end_line, end_col = _scan_raw_string(source, i, line, col)
            tokens.append(Token("string", source[i:end], line, col, end_line))
            i, line, col = end, end_line, end_col
            continue

        if ch == '"' or (ch in ("b", "c") and i + 1 < n and source[i + 1] == '"'):
            q_idx = i if ch == '"' else i + 1
            end, end_line, end_col = _scan_quoted_string(source, q_idx, line, col + (q_idx - i))
            tokens.append(Token("string", source[i:end], line, col, end_line))
            i, line, col = end, end_line, end_col
            continue

        if ch == "'" or (ch == "b" and i + 1 < n and source[i + 1] == "'"):
            char_end = _try_scan_char_literal(source, i)
            if char_end is not None:
                tokens.append(Token("char", source[i:char_end], line, col, line))
                i, col = char_end, col + (char_end - i)
                continue

        if ch.isdigit():
            end = _scan_number_end(source, i)
            tokens.append(Token("number", source[i:end], line, col, line))
            i, col = end, col + (end - i)
            continue

        is_raw_ident = ch == "r" and i + 2 < n and source[i + 1] == "#" and (
            source[i + 2].isalpha() or source[i + 2] == "_"
        )
        if is_raw_ident or ch.isalpha() or ch == "_":
            end = _scan_ident_end(source, i)
            tokens.append(Token("ident", source[i:end], line, col, line))
            i, col = end, col + (end - i)
            continue

        if i + 1 < n and source[i : i + 2] in ("::", "=>", "->"):
            tokens.append(Token("punct", source[i : i + 2], line, col, line))
            i, col = i + 2, col + 2
            continue

        tokens.append(Token("punct", ch, line, col, line))
        i, col = i + 1, col + 1

    return tokens


def _find_matching_delim(tokens: Sequence[Token], open_idx: int) -> int:
    """Return index of matching closing delimiter for `tokens[open_idx]`."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    opener = tokens[open_idx].text
    closer = pairs[opener]
    depth = 1
    for i in range(open_idx + 1, len(tokens)):
        tok = tokens[i]
        if tok.kind == "punct":
            if tok.text == opener:
                depth += 1
            elif tok.text == closer:
                depth -= 1
                if depth == 0:
                    return i
    return len(tokens) - 1


def _next_code_idx(tokens: Sequence[Token], start: int) -> int | None:
    """Return next non-comment token index at or after `start`."""
    for i in range(start, len(tokens)):
        if tokens[i].kind != "comment":
            return i
    return None


def _prev_code_idx(tokens: Sequence[Token], start: int) -> int | None:
    """Return previous non-comment token index at or before `start`."""
    for i in range(start, -1, -1):
        if tokens[i].kind != "comment":
            return i
    return None


def _eval_cfg_tokens(
    tokens: Sequence[Token],
    start: int,
    end: int,
    env: dict[str, bool],
) -> bool | None:
    """Evaluate a Rust `cfg(...)` predicate under 3-valued logic (True/False/None)."""
    code = [t for t in tokens[start:end] if t.kind != "comment"]
    if not code:
        return None
    val, _ = _parse_cfg_node(code, 0, env)
    return val


def _combine_cfg_op(name: str, args: Sequence[bool | None]) -> bool | None:
    """Combine child 3-valued logic results for `not`, `all`, or `any`."""
    if name == "not":
        arg = args[0] if args else None
        return None if arg is None else (not arg)
    if name == "all":
        if any(a is False for a in args):
            return False
        return True if all(a is True for a in args) else None
    if name == "any":
        if any(a is True for a in args):
            return True
        return False if all(a is False for a in args) else None
    return None


def _parse_cfg_node(
    code: Sequence[Token],
    idx: int,
    env: dict[str, bool],
) -> tuple[bool | None, int]:
    """Parse and evaluate one cfg predicate starting at `code[idx]`."""
    if idx >= len(code) or code[idx].kind != "ident":
        return None, min(idx + 1, len(code))
    name = code[idx].text
    nxt = idx + 1
    if nxt < len(code) and code[nxt].kind == "punct" and code[nxt].text == "(":
        close = _find_matching_delim(code, nxt)
        args: list[bool | None] = []
        p = nxt + 1
        while p < close:
            if code[p].kind == "punct" and code[p].text == ",":
                p += 1
                continue
            val, p = _parse_cfg_node(code, p, env)
            args.append(val)
        return _combine_cfg_op(name, args), close + 1
    if nxt + 1 < len(code) and code[nxt].kind == "punct" and code[nxt].text == "=":
        return env.get(f"{name}={code[nxt + 1].text}"), nxt + 2
    return env.get(name), nxt


def _parse_attribute(tokens: Sequence[Token], hash_idx: int) -> tuple[bool, int, int] | None:
    """Parse `#[...]` or `#![...]` starting at `#`; returns `(is_inner, open_b, close_b)`."""
    i = _next_code_idx(tokens, hash_idx + 1)
    if i is None:
        return None
    is_inner = False
    if tokens[i].kind == "punct" and tokens[i].text == "!":
        is_inner = True
        i = _next_code_idx(tokens, i + 1)
        if i is None:
            return None
    if tokens[i].kind == "punct" and tokens[i].text == "[":
        return is_inner, i, _find_matching_delim(tokens, i)
    return None


def _attr_cfg_inner_slice(
    tokens: Sequence[Token],
    open_b: int,
    close_b: int,
) -> tuple[int, int] | None:
    """If attribute is `#[cfg(...)]`, return `(start, end)` inside `(...)`."""
    first = _next_code_idx(tokens, open_b + 1)
    if first is None or first >= close_b or tokens[first].kind != "ident" or tokens[first].text != "cfg":
        return None
    lparen = _next_code_idx(tokens, first + 1)
    if lparen is None or lparen >= close_b or tokens[lparen].text != "(":
        return None
    rparen = _find_matching_delim(tokens, lparen)
    return (lparen + 1, rparen) if rparen < close_b else None


def _attr_has_ignore(tokens: Sequence[Token], open_b: int, close_b: int) -> bool:
    """Return True if attribute is `#[ignore...]` or `#[cfg_attr(..., ignore...)]`."""
    code = [t for t in tokens[open_b + 1 : close_b] if t.kind != "comment"]
    if not code:
        return False
    if code[0].kind == "ident" and code[0].text == "ignore":
        return True
    if code[0].kind == "ident" and code[0].text == "cfg_attr":
        return any(t.kind == "ident" and t.text == "ignore" for t in code[1:])
    return False


def _attr_has_test(tokens: Sequence[Token], open_b: int, close_b: int) -> bool:
    """Return True if attribute is `#[test]` or `#[...::test]`."""
    code = [t for t in tokens[open_b + 1 : close_b] if t.kind != "comment"]
    if not code:
        return False
    if len(code) == 1 and code[0].kind == "ident" and code[0].text == "test":
        return True
    return len(code) >= 3 and code[-1].kind == "ident" and code[-1].text == "test" and code[-2].text == "::"


def _attr_has_mutants_skip(tokens: Sequence[Token], open_b: int, close_b: int) -> bool:
    """Return True if attribute mentions `mutants::skip`."""
    code = [t for t in tokens[open_b + 1 : close_b] if t.kind != "comment"]
    return any(
        code[idx].kind == "ident"
        and code[idx].text == "mutants"
        and code[idx + 1].text == "::"
        and code[idx + 2].kind == "ident"
        and code[idx + 2].text == "skip"
        for idx in range(len(code) - 2)
    )


def _attr_path_value(tokens: Sequence[Token], open_b: int, close_b: int) -> str | None:
    """If attribute is `#[path = "..."]`, return the unquoted relative path."""
    code = [t for t in tokens[open_b + 1 : close_b] if t.kind != "comment"]
    if (
        len(code) == 3
        and code[0].kind == "ident"
        and code[0].text == "path"
        and code[1].text == "="
        and code[2].kind == "string"
        and code[2].text.startswith('"')
        and code[2].text.endswith('"')
    ):
        return code[2].text[1:-1]
    return None


def _skip_outer_attrs(tokens: Sequence[Token], start_idx: int) -> int | None:
    """Skip leading outer `#[...]` attributes starting at `start_idx`."""
    i = _next_code_idx(tokens, start_idx)
    while i is not None and tokens[i].kind == "punct" and tokens[i].text == "#":
        parsed = _parse_attribute(tokens, i)
        if parsed is None or parsed[0]:
            break
        i = _next_code_idx(tokens, parsed[2] + 1)
    return i


def _preceding_opens_braced_item(tokens: Sequence[Token], start_idx: int, brace_idx: int) -> bool:
    """Return True if tokens in `[start_idx, brace_idx)` introduce an item/macro block."""
    code = [t for t in tokens[start_idx:brace_idx] if t.kind != "comment"]
    if not code or (code[-1].kind == "punct" and code[-1].text == "!"):
        return True
    # Statements starting with `return`, `break`, or `let` end at `;` (or enclosing `}`),
    # even when their expression contains `if ... { ... } else { ... }` or `match ... { ... }`.
    if code[0].kind == "ident" and code[0].text in ("return", "break", "let"):
        return False
    item_keywords = {
        "fn", "struct", "enum", "trait", "union", "mod", "impl",
        "match", "if", "else", "for", "while", "loop",
    }
    for tok in code:
        if tok.kind == "punct" and tok.text == "=":
            return False
        if tok.kind == "ident" and tok.text in item_keywords:
            return True
    return False


def _item_or_stmt_end_idx(tokens: Sequence[Token], start_idx: int) -> int:
    """Return token index ending the item, block, match arm, or statement at `start_idx`."""
    n = len(tokens)
    i = _skip_outer_attrs(tokens, start_idx)
    if i is None:
        return n - 1

    first = tokens[i]
    is_if_chain = first.kind == "ident" and first.text in ("if", "else")
    is_braced = (first.kind == "punct" and first.text == "{") or (
        first.kind == "ident" and first.text in BRACED_START_KEYWORDS
    )
    paren = bracket = brace = 0
    seen_arrow = False

    j = i
    while j < n:
        tok = tokens[j]
        if tok.kind != "punct":
            j += 1
            continue
        t = tok.text
        if t == "(":
            paren += 1
        elif t == ")":
            if paren == 0:
                return max(i, j - 1)
            paren -= 1
        elif t == "[":
            bracket += 1
        elif t == "]":
            if bracket == 0:
                return max(i, j - 1)
            bracket -= 1
        elif t == "{":
            if paren == 0 and bracket == 0 and brace == 0:
                close = _find_matching_delim(tokens, j)
                if is_if_chain:
                    nxt = _next_code_idx(tokens, close + 1)
                    if nxt is not None and tokens[nxt].kind == "ident" and tokens[nxt].text == "else":
                        j = nxt + 1
                        continue
                    return close
                if seen_arrow:
                    nxt = _next_code_idx(tokens, close + 1)
                    return nxt if nxt is not None and tokens[nxt].text == "," else close
                if is_braced or _preceding_opens_braced_item(tokens, i, j):
                    return close
                j = close + 1
                continue
            brace += 1
        elif t == "}":
            if paren == 0 and bracket == 0 and brace == 0:
                prev = _prev_code_idx(tokens, j - 1)
                return prev if prev is not None and prev >= i else i
            brace -= 1
        elif paren == 0 and bracket == 0 and brace == 0:
            if t == ";":
                return j
            if t == "=>":
                seen_arrow = True
            elif t == "," and seen_arrow:
                return j
        j += 1

    return n - 1


def _is_proptest_macro_at(tokens: Sequence[Token], idx: int) -> int | None:
    """If `tokens[idx]` starts `proptest!` or `proptest::proptest!`, return open-delim index."""
    t = tokens[idx]
    if t.kind != "ident" or t.text != "proptest":
        return None
    nxt = _next_code_idx(tokens, idx + 1)
    if nxt is None:
        return None
    if tokens[nxt].kind == "punct" and tokens[nxt].text == "::":
        nxt2 = _next_code_idx(tokens, nxt + 1)
        if nxt2 is None or tokens[nxt2].kind != "ident" or tokens[nxt2].text != "proptest":
            return None
        bang = _next_code_idx(tokens, nxt2 + 1)
    else:
        bang = nxt
    if bang is None or tokens[bang].text != "!":
        return None
    opener = _next_code_idx(tokens, bang + 1)
    if opener is None or tokens[opener].kind != "punct" or tokens[opener].text not in ("{", "(", "["):
        return None
    return opener


def _is_zero_case_proptest_config(tokens: Sequence[Token], open_b: int, close_b: int) -> bool:
    """Return True if an inner `#![proptest_config(...)]` configures zero cases."""
    code = [t for t in tokens[open_b + 1 : close_b] if t.kind != "comment"]
    if not any(t.kind == "ident" and t.text == "proptest_config" for t in code):
        return False
    for idx, tok in enumerate(code):
        if tok.kind != "ident":
            continue
        if (
            tok.text == "cases"
            and idx + 2 < len(code)
            and code[idx + 1].text == ":"
            and code[idx + 2].kind == "number"
            and parse_rust_int_literal(code[idx + 2].text) == 0
        ):
            return True
        if (
            tok.text == "with_cases"
            and idx + 3 < len(code)
            and code[idx + 1].text == "("
            and code[idx + 2].kind == "number"
            and code[idx + 3].text == ")"
            and parse_rust_int_literal(code[idx + 2].text) == 0
        ):
            return True
    return False


def _audit_proptest_macro_fn(
    rel_path: str,
    tokens: Sequence[Token],
    bounds: tuple[int, int],
    flags: tuple[bool, frozenset[int]],
) -> tuple[int, str | None, list[str]]:
    """Validate one `fn` inside `proptest!`, returning `(next_idx, valid_name, violations)`."""
    fn_idx, close_idx = bounds
    is_ignored, compiled_out_lines = flags
    violations: list[str] = []

    name_idx = _next_code_idx(tokens, fn_idx + 1)
    if name_idx is None or name_idx >= close_idx or tokens[name_idx].kind != "ident":
        return fn_idx + 1, None, violations

    fn_name = tokens[name_idx].text
    fn_line = tokens[name_idx].line
    if not fn_name.startswith("proptest_"):
        violations.append(
            f"{rel_path}:{fn_line}: property test `{fn_name}` inside `proptest!` "
            "must start with `proptest_` so `mise run proptest` and diff coverage run it"
        )
    if is_ignored:
        violations.append(
            f"{rel_path}:{fn_line}: property test `{fn_name}` must not be marked `#[ignore]`"
        )
    if fn_line in compiled_out_lines or tokens[fn_idx].line in compiled_out_lines:
        violations.append(
            f"{rel_path}:{fn_line}: property test `{fn_name}` is compiled out by `#[cfg(...)]`"
        )

    lparen = _next_code_idx(tokens, name_idx + 1)
    if lparen is None or lparen >= close_idx or tokens[lparen].text != "(":
        return name_idx + 1, None, violations
    rparen = _find_matching_delim(tokens, lparen)
    if not any(t.kind != "comment" for t in tokens[lparen + 1 : rparen]):
        violations.append(
            f"{rel_path}:{fn_line}: property test `{fn_name}` has no generated inputs"
        )

    next_idx = rparen + 1
    after = _next_code_idx(tokens, rparen + 1)
    while after is not None and after < close_idx:
        if tokens[after].kind == "punct" and tokens[after].text == "{":
            next_idx = _find_matching_delim(tokens, after) + 1
            break
        if tokens[after].kind == "punct" and tokens[after].text == ";":
            next_idx = after + 1
            break
        after += 1

    valid_name = fn_name if not violations else None
    return next_idx, valid_name, violations


def _scan_proptest_block(
    rel_path: str,
    tokens: Sequence[Token],
    span: tuple[int, int],
    flags: tuple[bool, frozenset[int]],
) -> tuple[list[str], set[int], set[str]]:
    """Audit one `proptest! { ... }` block and return `(violations, fn_indices, valid_names)`."""
    open_idx, close_idx = span
    outer_ignored, compiled_out_lines = flags
    violations: list[str] = []
    macro_fn_indices: set[int] = set()
    valid_names: set[str] = set()
    has_zero_cases = False
    i = open_idx + 1
    pending_ignore = outer_ignored

    while i < close_idx:
        tok = tokens[i]
        if tok.kind == "comment":
            i += 1
            continue

        if tok.kind == "punct" and tok.text == "#":
            parsed = _parse_attribute(tokens, i)
            if parsed is not None:
                is_inner, attr_open, attr_close = parsed
                if _attr_has_ignore(tokens, attr_open, attr_close):
                    pending_ignore = True
                if is_inner and _is_zero_case_proptest_config(tokens, attr_open, attr_close):
                    has_zero_cases = True
                    violations.append(
                        f"{rel_path}:{tok.line}: proptest_config sets 0 cases "
                        "(property tests must execute generated cases)"
                    )
                i = attr_close + 1
                continue

        if tok.kind == "ident" and tok.text == "fn":
            macro_fn_indices.add(i)
            i, valid_name, fn_violations = _audit_proptest_macro_fn(
                rel_path, tokens, (i, close_idx), (pending_ignore, compiled_out_lines)
            )
            violations.extend(fn_violations)
            if valid_name is not None and not has_zero_cases:
                valid_names.add(valid_name)
            pending_ignore = outer_ignored
            continue

        if tok.kind == "punct" and tok.text in ("{", "(", "["):
            i = _find_matching_delim(tokens, i) + 1
            continue

        i += 1

    return violations, macro_fn_indices, (set() if has_zero_cases else valid_names)


def _call_has_at_least_two_args(tokens: Sequence[Token], lparen: int, rparen: int) -> bool:
    """Return True if a parenthesized argument list has >= 2 non-empty arguments."""
    depth = 0
    saw_before = False
    saw_comma = False
    saw_after = False
    for idx in range(lparen + 1, rparen):
        tok = tokens[idx]
        if tok.kind == "comment":
            continue
        if tok.kind == "punct":
            if tok.text in ("(", "[", "{"):
                depth += 1
            elif tok.text in (")", "]", "}"):
                depth = max(0, depth - 1)
            elif tok.text == "," and depth == 0:
                saw_comma = True
                continue
        if saw_comma:
            saw_after = True
        else:
            saw_before = True
    return saw_before and saw_comma and saw_after


def _split_top_level_commas(code: Sequence[Token]) -> list[list[Token]]:
    """Split a token slice on depth-0 commas (for tuple patterns, types, and initializers)."""
    parts: list[list[Token]] = []
    cur: list[Token] = []
    depth = 0
    for tok in code:
        if tok.kind == "punct":
            if tok.text in ("(", "[", "{"):
                depth += 1
            elif tok.text in (")", "]", "}"):
                depth = max(0, depth - 1)
            elif tok.text == "," and depth == 0:
                parts.append(cur)
                cur = []
                continue
        cur.append(tok)
    if cur:
        parts.append(cur)
    return parts


def _unwrap_paren_group(code: Sequence[Token]) -> list[Token] | None:
    """If `code` is a single matching `(...)` group, return its inner tokens."""
    if len(code) < 2 or code[0].text != "(" or code[-1].text != ")":
        return None
    if _find_matching_delim(code, 0) != len(code) - 1:
        return None
    return list(code[1:-1])


def _bind_runner_pattern(
    pat: Sequence[Token],
    ty: Sequence[Token],
    init: Sequence[Token],
    runner_vars: set[str],
) -> None:
    """Pair a `let` pattern (simple or tuple) with its type/initializer to record `TestRunner` vars."""
    if not pat:
        return
    pat_inner = _unwrap_paren_group(pat)
    if pat_inner is not None:
        pat_parts = _split_top_level_commas(pat_inner)
        ty_inner = _unwrap_paren_group(ty)
        ty_parts = _split_top_level_commas(ty_inner) if ty_inner is not None else []
        init_inner = _unwrap_paren_group(init)
        init_parts = _split_top_level_commas(init_inner) if init_inner is not None else []
        for idx, sub_pat in enumerate(pat_parts):
            sub_ty = ty_parts[idx] if idx < len(ty_parts) else ()
            sub_init = init_parts[idx] if idx < len(init_parts) else ()
            _bind_runner_pattern(sub_pat, sub_ty, sub_init, runner_vars)
        return

    # Simple binding: `[ref] [mut] <ident>`.
    p = 0
    while p < len(pat) and pat[p].kind == "ident" and pat[p].text in ("ref", "mut"):
        p += 1
    if p < len(pat) and pat[p].kind == "ident":
        has_runner = any(
            t.kind == "ident" and t.text == "TestRunner" for t in (*ty, *init)
        )
        if has_runner:
            runner_vars.add(pat[p].text)


def _split_let_binding(stmt_code: Sequence[Token]) -> tuple[list[Token], list[Token], list[Token]]:
    """Split tokens after `let` into `(pattern, type_tokens, init_tokens)`."""
    depth = 0
    colon_idx: int | None = None
    eq_idx: int | None = None
    for idx, tok in enumerate(stmt_code):
        if tok.kind == "punct":
            if tok.text in ("(", "[", "{"):
                depth += 1
            elif tok.text in (")", "]", "}"):
                depth = max(0, depth - 1)
            elif depth == 0:
                if tok.text == ":" and colon_idx is None and eq_idx is None:
                    colon_idx = idx
                elif tok.text == "=" and eq_idx is None:
                    eq_idx = idx
                    break
    if eq_idx is None:
        pat_end = colon_idx if colon_idx is not None else len(stmt_code)
        ty = list(stmt_code[colon_idx + 1 :]) if colon_idx is not None else []
        return list(stmt_code[:pat_end]), ty, []
    pat_end = colon_idx if colon_idx is not None else eq_idx
    ty = list(stmt_code[colon_idx + 1 : eq_idx]) if colon_idx is not None else []
    init = list(stmt_code[eq_idx + 1 :])
    if init and init[-1].text == ";":
        init.pop()
    return list(stmt_code[:pat_end]), ty, init


def _collect_test_runner_vars(tokens: Sequence[Token], body_open: int, body_close: int) -> set[str]:
    """Collect local variable names bound to or typed with `TestRunner` (simple and tuple `let`)."""
    runner_vars: set[str] = set()
    i = body_open + 1
    while i < body_close:
        if tokens[i].kind == "ident" and tokens[i].text == "let":
            stmt_end = min(_item_or_stmt_end_idx(tokens, i), body_close - 1)
            stmt_code = [t for t in tokens[i + 1 : stmt_end + 1] if t.kind != "comment"]
            pat, ty, init = _split_let_binding(stmt_code)
            _bind_runner_pattern(pat, ty, init, runner_vars)
            i = stmt_end + 1
            continue
        i += 1
    return runner_vars


def _receiver_is_test_runner(
    tokens: Sequence[Token],
    body_open: int,
    dot_idx: int,
    runner_vars: set[str],
) -> bool:
    """Return True if the call receiver immediately before `.` or `::` is a `TestRunner`."""
    prev = _prev_code_idx(tokens, dot_idx - 1)
    if prev is None or prev <= body_open:
        return False
    if tokens[dot_idx].text == "::":
        return tokens[prev].kind == "ident" and tokens[prev].text == "TestRunner"
    if tokens[prev].kind == "ident" and tokens[prev].text in runner_vars:
        return True
    # Chained call such as `TestRunner::default().run(...)` or `TestRunner::new(cfg).run(...)`.
    if tokens[prev].kind == "punct" and tokens[prev].text == ")":
        depth = 1
        k = prev - 1
        while k > body_open and depth > 0:
            if tokens[k].kind == "punct":
                if tokens[k].text == ")":
                    depth += 1
                elif tokens[k].text == "(":
                    depth -= 1
            k -= 1
        # Scan backward over the callee path before `(`.
        while k > body_open:
            if tokens[k].kind == "comment":
                k -= 1
                continue
            if tokens[k].kind == "ident" and tokens[k].text == "TestRunner":
                return True
            if tokens[k].kind == "ident" or tokens[k].text == "::":
                k -= 1
                continue
            break
    return False


def _fn_body_uses_proptest(tokens: Sequence[Token], body_open: int, body_close: int) -> bool:
    """Return True if a function body executes generated cases via `proptest!` or `TestRunner::run`."""
    runner_vars = _collect_test_runner_vars(tokens, body_open, body_close)
    for idx in range(body_open + 1, body_close):
        tok = tokens[idx]
        if tok.kind == "comment":
            continue
        opener = _is_proptest_macro_at(tokens, idx)
        if opener is not None:
            closer = _find_matching_delim(tokens, opener)
            if any(t.kind != "comment" for t in tokens[opener + 1 : closer]):
                return True
        if tok.kind == "ident" and tok.text == "run":
            prev = _prev_code_idx(tokens, idx - 1)
            lparen = _next_code_idx(tokens, idx + 1)
            if (
                prev is not None
                and prev > body_open
                and tokens[prev].text in (".", "::")
                and lparen is not None
                and lparen < body_close
                and tokens[lparen].text == "("
                and _receiver_is_test_runner(tokens, body_open, prev, runner_vars)
            ):
                rparen = _find_matching_delim(tokens, lparen)
                if rparen < body_close and _call_has_at_least_two_args(tokens, lparen, rparen):
                    return True
    return False


def _line_has_nomutant_reason(tokens: Sequence[Token], attr_idx: int, lines: Sequence[str]) -> bool:
    """Return True if `#[mutants::skip]` has a valid `//nomutant:` reason inline or above."""
    attr_line = tokens[attr_idx].line
    for tok in tokens[attr_idx + 1 :]:
        if tok.line > attr_line:
            break
        if tok.kind == "comment":
            m = NOMUTANT_VALID_RE.match(tok.text)
            if m and has_valid_reason(m.group(1)):
                return True

    cur_line = attr_line - 1
    while cur_line >= 1:
        stripped = lines[cur_line - 1].strip()
        if not stripped:
            return False
        if stripped.startswith("//"):
            m = NOMUTANT_VALID_RE.match(stripped)
            if m and has_valid_reason(m.group(1)):
                return True
            cur_line -= 1
            continue
        if stripped.startswith("#[") or stripped.startswith("]"):
            cur_line -= 1
            continue
        return False
    return False


def _nomutant_attaches_to_skip(
    comment_line: int,
    lines: Sequence[str],
    line_sets: tuple[set[int], set[int], set[int]],
) -> bool:
    """Return True if a valid `//nomutant:` comment attaches to a `#[mutants::skip]` attribute."""
    code_lines, mutants_skip_lines, attr_lines = line_sets
    if comment_line in mutants_skip_lines:
        return True
    if comment_line in code_lines:
        # An inline `//nomutant:` on ordinary code cannot attach to a following attribute.
        return False
    cur = comment_line + 1
    total = len(lines)
    while cur <= total:
        stripped = lines[cur - 1].strip()
        if not stripped:
            return False
        if cur in mutants_skip_lines:
            return True
        if stripped.startswith("//") or cur in attr_lines:
            cur += 1
            continue
        return False
    return False


def _attach_standalone_noprop(
    rel_path: str,
    comment_idx: int,
    tokens: Sequence[Token],
    lines: Sequence[str],
) -> tuple[int, int] | str:
    """Resolve `(start_line, end_line)` exempted by a standalone `//noprop: <reason>`."""
    comment_tok = tokens[comment_idx]
    target_idx = _next_code_idx(tokens, comment_idx + 1)
    if target_idx is None:
        return (
            f"{rel_path}:{comment_tok.line}: dangling `//noprop` annotation at end of file "
            "(must be inline or immediately above a code item/statement)"
        )
    target_line = tokens[target_idx].line
    for ln in range(comment_tok.line + 1, target_line):
        if not lines[ln - 1].strip():
            return (
                f"{rel_path}:{comment_tok.line}: dangling `//noprop` annotation followed by a "
                "blank line (place it inline or directly above the target item/statement)"
            )
    end_idx = _item_or_stmt_end_idx(tokens, target_idx)
    return comment_tok.line, tokens[end_idx].end_line


def _audit_comment_annotations(
    rel_path: str,
    tokens: Sequence[Token],
    lines: Sequence[str],
    line_sets: tuple[set[int], set[int], set[int]],
) -> tuple[set[int], list[str], list[str]]:
    """Validate `//noprop` and `//nomutant` comments and resolve exempted lines."""
    code_lines = line_sets[0]
    exempt_lines: set[int] = set()
    noprop_violations: list[str] = []
    mutant_violations: list[str] = []

    for idx, tok in enumerate(tokens):
        if tok.kind != "comment":
            continue
        text = tok.text
        if not text.startswith("//"):
            if BLOCK_ANNOTATION_RE.match(text):
                noprop_violations.append(
                    f"{rel_path}:{tok.line}: block comment escape hatch is not supported; "
                    "use `//noprop: <reason>` or `//nomutant: <reason>`"
                )
            continue

        if NOPROP_PREFIX_RE.match(text):
            m = NOPROP_VALID_RE.match(text)
            if not m or not has_valid_reason(m.group(1)):
                noprop_violations.append(
                    f"{rel_path}:{tok.line}: bare or empty `//noprop` annotation; "
                    "use `//noprop: <reason>` with a concrete explanation"
                )
            elif tok.line in code_lines:
                exempt_lines.add(tok.line)
            else:
                attached = _attach_standalone_noprop(rel_path, idx, tokens, lines)
                if isinstance(attached, str):
                    noprop_violations.append(attached)
                else:
                    exempt_lines.update(range(attached[0], attached[1] + 1))
        elif NOMUTANT_PREFIX_RE.match(text):
            m = NOMUTANT_VALID_RE.match(text)
            if not m or not has_valid_reason(m.group(1)):
                mutant_violations.append(
                    f"{rel_path}:{tok.line}: bare or empty `//nomutant` annotation; "
                    "use `//nomutant: <reason>` with a concrete explanation"
                )
            elif not _nomutant_attaches_to_skip(tok.line, lines, line_sets):
                mutant_violations.append(
                    f"{rel_path}:{tok.line}: dangling `//nomutant` annotation "
                    "(must be inline or immediately above a `#[mutants::skip]` attribute)"
                )

    return exempt_lines, noprop_violations, mutant_violations


def _collect_cfg_and_skip_lines(
    rel_path: str,
    tokens: Sequence[Token],
    lines: Sequence[str],
) -> tuple[set[int], set[int], set[int], set[int], list[str]]:
    """Resolve `#[cfg(...)]` spans, attribute lines, and `#[mutants::skip]` spans."""
    test_only: set[int] = set()
    compiled_out: set[int] = set()
    mutants_skip_lines: set[int] = set()
    attr_lines: set[int] = set()
    mutant_violations: list[str] = []
    total_lines = len(lines)

    for idx, tok in enumerate(tokens):
        if tok.kind != "punct" or tok.text != "#":
            continue
        parsed = _parse_attribute(tokens, idx)
        if parsed is None:
            continue
        is_inner, open_b, close_b = parsed
        attr_span = range(tok.line, tokens[close_b].end_line + 1)
        attr_lines.update(attr_span)

        if _attr_has_mutants_skip(tokens, open_b, close_b):
            mutants_skip_lines.update(attr_span)
            if not _line_has_nomutant_reason(tokens, idx, lines):
                mutant_violations.append(
                    f"{rel_path}:{tok.line}: `#[mutants::skip]` requires an adjacent "
                    "`//nomutant: <reason>` comment explaining why the mutant is untestable"
                )

        cfg_slice = _attr_cfg_inner_slice(tokens, open_b, close_b)
        if cfg_slice is None:
            continue
        is_test_only = _eval_cfg_tokens(tokens, cfg_slice[0], cfg_slice[1], TEST_ONLY_CFG_ENV) is False
        is_compiled_out = _eval_cfg_tokens(tokens, cfg_slice[0], cfg_slice[1], DEBUG_LINUX_CFG_ENV) is False
        if not is_test_only and not is_compiled_out:
            continue

        if is_inner:
            scope_start, scope_end = _enclosing_brace_span(tokens, idx, total_lines)
        else:
            target = _next_code_idx(tokens, close_b + 1)
            if target is None:
                continue
            scope_start = tok.line
            scope_end = tokens[_item_or_stmt_end_idx(tokens, target)].end_line

        if is_test_only:
            test_only.update(range(scope_start, scope_end + 1))
        if is_compiled_out:
            compiled_out.update(range(scope_start, scope_end + 1))

    return test_only, compiled_out, mutants_skip_lines, attr_lines, mutant_violations


def _audit_standalone_proptest_fn(
    rel_path: str,
    tokens: Sequence[Token],
    fn_idx: int,
    context: tuple[Sequence[tuple[int, int]], set[int], frozenset[int]],
) -> tuple[str | None, list[str]]:
    """Validate a standalone `fn proptest_*` outside `proptest!`."""
    pending_attrs, macro_fn_indices, compiled_out_lines = context
    violations: list[str] = []
    name_idx = _next_code_idx(tokens, fn_idx + 1)
    if name_idx is None or tokens[name_idx].kind != "ident":
        return None, violations
    fn_name = tokens[name_idx].text
    fn_line = tokens[name_idx].line
    if not fn_name.startswith("proptest_") or fn_idx in macro_fn_indices:
        return None, violations

    if any(_attr_has_ignore(tokens, ob, cb) for ob, cb in pending_attrs):
        violations.append(
            f"{rel_path}:{fn_line}: property test `{fn_name}` must not be marked `#[ignore]`"
        )
    if not any(_attr_has_test(tokens, ob, cb) for ob, cb in pending_attrs):
        return None, violations
    if fn_line in compiled_out_lines or tokens[fn_idx].line in compiled_out_lines:
        violations.append(
            f"{rel_path}:{fn_line}: property test `{fn_name}` is compiled out by `#[cfg(...)]`"
        )
    body_pair = _find_fn_body_braces(tokens, name_idx + 1)
    if body_pair is None or not _fn_body_uses_proptest(tokens, body_pair[0], body_pair[1]):
        violations.append(
            f"{rel_path}:{fn_line}: test `{fn_name}` uses the `proptest_` prefix "
            "outside `proptest!` without executing generated cases via `proptest!` or `TestRunner::run`"
        )
    return (fn_name if not violations else None), violations


def _audit_proptest_definitions(
    rel_path: str,
    tokens: Sequence[Token],
    compiled_out_lines: frozenset[int],
) -> tuple[frozenset[str], list[str]]:
    """Audit all `proptest!` blocks and `fn proptest_*` definitions in one file."""
    violations: list[str] = []
    macro_fn_indices: set[int] = set()
    property_names: set[str] = set()
    pending_attrs: list[tuple[int, int]] = []
    i = 0

    while i < len(tokens):
        tok = tokens[i]
        if tok.kind == "comment":
            i += 1
            continue

        if tok.kind == "punct" and tok.text == "#":
            parsed = _parse_attribute(tokens, i)
            if parsed is not None:
                is_inner, open_b, close_b = parsed
                if not is_inner:
                    pending_attrs.append((open_b, close_b))
                i = close_b + 1
                continue

        opener = _is_proptest_macro_at(tokens, i)
        if opener is not None:
            closer = _find_matching_delim(tokens, opener)
            if tok.line in compiled_out_lines:
                violations.append(
                    f"{rel_path}:{tok.line}: `proptest!` block is compiled out by `#[cfg(...)]`"
                )
            outer_ignored = any(_attr_has_ignore(tokens, ob, cb) for ob, cb in pending_attrs)
            block_violations, block_fns, block_names = _scan_proptest_block(
                rel_path, tokens, (opener, closer), (outer_ignored, compiled_out_lines)
            )
            violations.extend(block_violations)
            macro_fn_indices.update(block_fns)
            if tok.line not in compiled_out_lines:
                property_names.update(block_names)
            pending_attrs.clear()
            i = closer + 1
            continue

        if tok.kind == "ident" and tok.text == "fn":
            valid_name, fn_violations = _audit_standalone_proptest_fn(
                rel_path, tokens, i, (pending_attrs, macro_fn_indices, compiled_out_lines)
            )
            violations.extend(fn_violations)
            if valid_name is not None:
                property_names.add(valid_name)
            pending_attrs.clear()
            i += 1
            continue

        if tok.kind == "ident" and tok.text in ("pub", "async", "unsafe", "const", "extern"):
            i += 1
            continue
        if tok.kind == "punct" and tok.text == "(" and pending_attrs:
            i = _find_matching_delim(tokens, i) + 1
            continue

        pending_attrs.clear()
        i += 1

    return frozenset(property_names), violations


def analyze_rust_file(rel_path: str, source: str) -> FileAnalysis:
    """Run complete single-file static analysis on Rust source text."""
    lines = source.splitlines()
    tokens = tokenize_rust(source)
    code_lines = {
        ln
        for tok in tokens
        if tok.kind != "comment"
        for ln in range(tok.line, tok.end_line + 1)
    }

    test_only_lines, compiled_out_lines, mutants_skip_lines, attr_lines, skip_mutant_violations = (
        _collect_cfg_and_skip_lines(rel_path, tokens, lines)
    )
    exempt_lines, noprop_violations, comment_mutant_violations = _audit_comment_annotations(
        rel_path, tokens, lines, (code_lines, mutants_skip_lines, attr_lines)
    )
    property_names, property_violations = _audit_proptest_definitions(
        rel_path, tokens, frozenset(compiled_out_lines)
    )
    fn_spans = _collect_fn_spans(tokens, test_only_lines, compiled_out_lines)

    return FileAnalysis(
        rel_path=rel_path,
        test_only_lines=frozenset(test_only_lines),
        compiled_out_lines=frozenset(compiled_out_lines),
        code_lines=frozenset(code_lines),
        noprop_exempt_lines=frozenset(exempt_lines),
        fn_spans=tuple(fn_spans),
        property_test_names=property_names,
        property_violations=tuple(property_violations),
        noprop_violations=tuple(noprop_violations),
        mutant_violations=tuple(comment_mutant_violations + skip_mutant_violations),
    )


def _enclosing_brace_span(
    tokens: Sequence[Token],
    inner_idx: int,
    total_lines: int,
) -> tuple[int, int]:
    """Return `(start_line, end_line)` of the `{ ... }` enclosing `inner_idx`, or whole file."""
    depth = 0
    for j in range(inner_idx - 1, -1, -1):
        t = tokens[j]
        if t.kind != "punct":
            continue
        if t.text == "}":
            depth += 1
        elif t.text == "{":
            if depth == 0:
                close = _find_matching_delim(tokens, j)
                return tokens[j].line, tokens[close].end_line
            depth -= 1
    return 1, total_lines


def _find_fn_body_braces(tokens: Sequence[Token], after_name_idx: int) -> tuple[int, int] | None:
    """Return `(open_brace_idx, close_brace_idx)` for a `fn` header, or None for `;` declarations."""
    paren = bracket = angle = 0
    for j in range(after_name_idx, len(tokens)):
        t = tokens[j]
        if t.kind != "punct":
            continue
        txt = t.text
        if txt == "(":
            paren += 1
        elif txt == ")":
            paren = max(0, paren - 1)
        elif txt == "[":
            bracket += 1
        elif txt == "]":
            bracket = max(0, bracket - 1)
        elif txt == "<" and paren == 0 and bracket == 0:
            angle += 1
        elif txt == ">" and paren == 0 and bracket == 0:
            angle = max(0, angle - 1)
        elif txt == ";" and paren == 0 and bracket == 0 and angle == 0:
            return None
        elif txt == "{" and paren == 0 and bracket == 0 and angle == 0:
            return j, _find_matching_delim(tokens, j)
    return None


def _collect_fn_spans(
    tokens: Sequence[Token],
    test_only_lines: set[int],
    compiled_out_lines: set[int],
) -> list[FnSpan]:
    """Collect spans of `fn` definitions that have a body."""
    spans: list[FnSpan] = []
    for idx, tok in enumerate(tokens):
        if tok.kind != "ident" or tok.text != "fn":
            continue
        name_idx = _next_code_idx(tokens, idx + 1)
        if name_idx is None or tokens[name_idx].kind != "ident":
            continue
        after = _next_code_idx(tokens, name_idx + 1)
        if after is None or tokens[after].kind != "punct" or tokens[after].text not in ("(", "<"):
            continue
        body = _find_fn_body_braces(tokens, after)
        if body is None:
            continue
        body_open, body_close = body
        sig_line = tok.line
        body_start = tokens[body_open].line
        body_end = tokens[body_close].end_line
        live_prod = (
            sig_line not in test_only_lines
            and sig_line not in compiled_out_lines
            and body_start not in test_only_lines
            and body_start not in compiled_out_lines
        )
        spans.append(
            FnSpan(
                name=tokens[name_idx].text,
                sig_line=sig_line,
                body_start_line=body_start,
                body_end_line=body_end,
                has_body_code=any(t.kind != "comment" for t in tokens[body_open + 1 : body_close]),
                live_prod=live_prod,
            )
        )
    return spans


def _resolve_external_mod_file(
    default_dir: pathlib.Path,
    explicit_dir: pathlib.Path,
    mod_name: str,
    path_override: str | None,
) -> pathlib.Path | None:
    """Resolve `mod <mod_name>;` using `explicit_dir` for `#[path]` and `default_dir` otherwise."""
    candidates = (
        [(explicit_dir / path_override).resolve()]
        if path_override is not None
        else [default_dir / f"{mod_name}.rs", default_dir / mod_name / "mod.rs"]
    )
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    return None


@dataclasses.dataclass
class _ModuleWalkState:
    """Mutable traversal accumulator for recursive Rust module resolution."""

    repo_root: pathlib.Path
    all_files: set[str]
    prod_files: set[str]
    test_only_files: set[str]
    visited: set[tuple[str, bool]]


def _file_has_test_only_inner_cfg(tokens: Sequence[Token]) -> bool:
    """Return True if a top-level `#![cfg(...)]` inner attribute marks the file test-only."""
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok.kind == "comment":
            i += 1
            continue
        if tok.kind == "punct" and tok.text == "#":
            parsed = _parse_attribute(tokens, i)
            if parsed is not None:
                is_inner, open_b, close_b = parsed
                if is_inner:
                    cfg_slice = _attr_cfg_inner_slice(tokens, open_b, close_b)
                    if (
                        cfg_slice is not None
                        and _eval_cfg_tokens(tokens, cfg_slice[0], cfg_slice[1], TEST_ONLY_CFG_ENV) is False
                    ):
                        return True
                    i = close_b + 1
                    continue
        break
    return False


def _walk_mod_scope(
    state: _ModuleWalkState,
    tokens: Sequence[Token],
    span: tuple[int, int],
    scope: tuple[pathlib.Path, pathlib.Path, bool],
) -> None:
    """Walk one Rust module token range, keeping separate default and explicit `#[path]` bases."""
    start_idx, end_idx = span
    default_dir, explicit_dir, scope_test_only = scope
    pending_test_only = False
    pending_path: str | None = None
    i = start_idx

    while i < end_idx:
        tok = tokens[i]
        if tok.kind == "comment":
            i += 1
            continue
        if tok.kind == "punct" and tok.text == "#":
            parsed = _parse_attribute(tokens, i)
            if parsed is not None:
                is_inner, open_b, close_b = parsed
                cfg_slice = _attr_cfg_inner_slice(tokens, open_b, close_b)
                is_test_cfg = (
                    cfg_slice is not None
                    and _eval_cfg_tokens(tokens, cfg_slice[0], cfg_slice[1], TEST_ONLY_CFG_ENV) is False
                )
                if is_inner and is_test_cfg:
                    scope_test_only = True
                elif not is_inner:
                    if is_test_cfg:
                        pending_test_only = True
                    path_val = _attr_path_value(tokens, open_b, close_b)
                    if path_val is not None:
                        pending_path = path_val
                i = close_b + 1
                continue
        if tok.kind == "ident" and tok.text == "pub":
            nxt = _next_code_idx(tokens, i + 1)
            i = _find_matching_delim(tokens, nxt) + 1 if nxt is not None and tokens[nxt].text == "(" else i + 1
            continue
        if tok.kind == "ident" and tok.text == "mod":
            name_idx = _next_code_idx(tokens, i + 1)
            after_idx = _next_code_idx(tokens, name_idx + 1) if name_idx is not None else None
            if (
                name_idx is not None
                and name_idx < end_idx
                and tokens[name_idx].kind == "ident"
                and after_idx is not None
                and after_idx < end_idx
            ):
                mod_name = tokens[name_idx].text
                child_test_only = scope_test_only or pending_test_only
                after_tok = tokens[after_idx]
                if after_tok.text == ";":
                    target = _resolve_external_mod_file(
                        default_dir, explicit_dir, mod_name, pending_path
                    )
                    if target is not None:
                        _walk_module_file(state, target, is_crate_root=False, in_test_only=child_test_only)
                    pending_test_only = False
                    pending_path = None
                    i = after_idx + 1
                    continue
                if after_tok.text == "{":
                    close_brace = _find_matching_delim(tokens, after_idx)
                    child_dir = (
                        (explicit_dir / pending_path).resolve()
                        if pending_path is not None
                        else default_dir / mod_name
                    )
                    _walk_mod_scope(
                        state,
                        tokens,
                        (after_idx + 1, close_brace),
                        (child_dir, child_dir, child_test_only),
                    )
                    pending_test_only = False
                    pending_path = None
                    i = close_brace + 1
                    continue

        if tok.kind == "punct" and tok.text in ("{", "(", "["):
            # Skip non-module bodies (`fn`, `impl`, `struct`, macros) at this level.
            pending_test_only = False
            pending_path = None
            i = _find_matching_delim(tokens, i) + 1
            continue

        pending_test_only = False
        pending_path = None
        i += 1


def _walk_module_file(
    state: _ModuleWalkState,
    file_path: pathlib.Path,
    *,
    is_crate_root: bool,
    in_test_only: bool,
) -> None:
    """Register `file_path` and recursively walk its declared child modules."""
    resolved = file_path.resolve()
    try:
        rel = resolved.relative_to(state.repo_root.resolve()).as_posix()
    except ValueError:
        return
    tokens = tokenize_rust(resolved.read_text(encoding="utf-8"))
    effective_test_only = in_test_only or _file_has_test_only_inner_cfg(tokens)
    visit_key = (rel, effective_test_only)
    if visit_key in state.visited:
        return
    state.visited.add(visit_key)
    state.all_files.add(rel)
    if effective_test_only:
        state.test_only_files.add(rel)
    else:
        state.prod_files.add(rel)

    explicit_dir = resolved.parent
    default_dir = (
        resolved.parent
        if is_crate_root or resolved.name in ("lib.rs", "main.rs", "mod.rs")
        else resolved.parent / resolved.stem
    )
    _walk_mod_scope(state, tokens, (0, len(tokens)), (default_dir, explicit_dir, effective_test_only))


def collect_target_module_files(repo_root: pathlib.Path, rel_root_src: str) -> set[str]:
    """Return every `.rs` file in the Rust module tree rooted at crate target `rel_root_src`."""
    root_path = repo_root / rel_root_src
    if not root_path.is_file():
        return set()
    state = _ModuleWalkState(
        repo_root=repo_root,
        all_files=set(),
        prod_files=set(),
        test_only_files=set(),
        visited=set(),
    )
    _walk_module_file(state, root_path, is_crate_root=True, in_test_only=False)
    return state.all_files


def find_test_only_module_files(repo_root: pathlib.Path) -> set[str]:
    """Resolve external module files reachable exclusively through test-only scopes."""
    crates_dir = repo_root / "crates"
    if not crates_dir.is_dir():
        return set()

    state = _ModuleWalkState(
        repo_root=repo_root,
        all_files=set(),
        prod_files=set(),
        test_only_files=set(),
        visited=set(),
    )
    for rs_path in sorted(crates_dir.glob("*/src/**/*.rs")):
        is_root = rs_path.name in ("lib.rs", "main.rs") or rs_path.parent.name == "bin"
        if is_root:
            _walk_module_file(state, rs_path, is_crate_root=True, in_test_only=False)
    # Also visit any orphaned `.rs` file not reached from a crate root.
    for rs_path in sorted(crates_dir.glob("*/src/**/*.rs")):
        rel = rs_path.resolve().relative_to(repo_root.resolve()).as_posix()
        if rel not in state.all_files:
            _walk_module_file(state, rs_path, is_crate_root=False, in_test_only=False)
    return state.test_only_files - state.prod_files


def _extract_toml_array_line(text: str) -> tuple[list[str], bool, str | None]:
    """Extract TOML string items, closing `]`, and trailing `# comment` from one line."""
    items: list[str] = []
    closed = False
    inline_comment: str | None = None
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in (" ", "\t", ","):
            i += 1
            continue
        if ch == "#":
            inline_comment = text[i + 1 :]
            break
        if ch == "]":
            closed = True
            i += 1
            continue
        if ch in ('"', "'"):
            quote = ch
            p = i + 1
            buf: list[str] = []
            while p < n:
                c = text[p]
                if quote == '"' and c == "\\" and p + 1 < n:
                    buf.append(text[p + 1])
                    p += 2
                    continue
                if c == quote:
                    p += 1
                    break
                buf.append(c)
                p += 1
            items.append("".join(buf))
            i = p
            continue
        i += 1
    return items, closed, inline_comment


def parse_mutants_toml(
    path: pathlib.Path,
    *,
    display_path: str | None = None,
) -> MutantsConfigAudit:
    """Parse `.cargo/mutants.toml` exclusions and verify every entry has a `# <reason>`."""
    if not path.is_file():
        return MutantsConfigAudit(exclude_globs=(), exclude_re=(), violations=())

    rel = display_path or path.as_posix()
    buckets: dict[str, list[str]] = {"exclude_globs": [], "exclude_re": []}
    violations: list[str] = []
    current_key: str | None = None
    pending_reason = False

    def record_items(line_no: int, text: str, reason_above: bool) -> bool:
        assert current_key is not None
        items, closed, inline = _extract_toml_array_line(text)
        has_inline = inline is not None and has_valid_reason(inline)
        for item in items:
            if not (reason_above or has_inline):
                violations.append(
                    f"{rel}:{line_no}: `{current_key}` entry `{item}` must have a "
                    "non-empty `# <reason>` comment directly above or inline"
                )
            buckets[current_key].append(item)
            reason_above = False
        return closed

    for line_no, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        stripped = raw.strip()
        if current_key is None:
            m = MUTANTS_KEY_RE.match(stripped)
            if not m:
                continue
            current_key = m.group(1) or m.group(2) or m.group(3)
            pending_reason = False
            rest = m.group(4).strip()
            if rest and record_items(line_no, rest, reason_above=False):
                current_key = None
            continue

        if not stripped:
            pending_reason = False
            continue
        if stripped.startswith("#"):
            if has_valid_reason(stripped[1:]):
                pending_reason = True
            continue
        closed = record_items(line_no, stripped, reason_above=pending_reason)
        pending_reason = False
        if closed:
            current_key = None

    return MutantsConfigAudit(
        exclude_globs=tuple(buckets["exclude_globs"]),
        exclude_re=tuple(buckets["exclude_re"]),
        violations=tuple(violations),
    )


def decode_git_path(raw: str) -> str:
    """Decode a Git diff path, handling C-quoted octal-escaped UTF-8 paths."""
    if len(raw) < 2 or not (raw.startswith('"') and raw.endswith('"')):
        return raw
    inner = raw[1:-1]
    out = bytearray()
    i = 0
    n = len(inner)
    while i < n:
        ch = inner[i]
        if ch == "\\" and i + 1 < n:
            nxt = inner[i + 1]
            if nxt in GIT_SIMPLE_ESCAPES:
                out.append(GIT_SIMPLE_ESCAPES[nxt])
                i += 2
                continue
            if i + 3 < n and all(c in "01234567" for c in inner[i + 1 : i + 4]):
                out.append(int(inner[i + 1 : i + 4], 8))
                i += 4
                continue
        out.extend(ch.encode("utf-8"))
        i += 1
    return out.decode("utf-8", errors="surrogateescape")


def parse_unified_diff_added_lines(diff_text: str) -> dict[str, set[int]]:
    """Parse `git diff -U0` output into `{rel_path: set_of_added_or_modified_lines}`."""
    changed: dict[str, set[int]] = {}
    current_file: str | None = None

    for line in diff_text.splitlines():
        if line.startswith("+++ "):
            target = line[4:].strip()
            if target == "/dev/null":
                current_file = None
            else:
                current_file = decode_git_path(target).removeprefix("b/")
            continue
        if current_file is None or not line.startswith("@@ "):
            continue
        m = HUNK_RE.match(line)
        if not m:
            continue
        start = int(m.group(1))
        count = 1 if m.group(2) is None else int(m.group(2))
        if count > 0:
            changed.setdefault(current_file, set()).update(range(start, start + count))

    return changed


def compute_line_coverage_from_segments(segments: Sequence[Sequence[object]]) -> dict[int, int]:
    """Reconstruct LLVM `LineCoverageStats` (`line -> execution_count`) for mapped lines.

    Each LLVM segment is `[line, col, count, hasCount, isRegionEntry, isGapRegion]`.
    Unmapped lines (comments, declarations, gap regions) are omitted.
    """
    by_line: dict[int, list[tuple[int, int, int, bool, bool, bool]]] = {}
    for seg in segments:
        entry = (int(seg[0]), int(seg[1]), int(seg[2]), bool(seg[3]), bool(seg[4]), bool(seg[5]))
        by_line.setdefault(entry[0], []).append(entry)

    if not by_line:
        return {}

    result: dict[int, int] = {}
    wrapped: tuple[int, int, int, bool, bool, bool] | None = None
    for line in range(1, max(by_line) + 1):
        line_segs = by_line.get(line, [])
        mapped = wrapped is not None and wrapped[3] and not wrapped[5]
        exec_count = wrapped[2] if mapped and wrapped is not None else 0

        for seg in line_segs:
            if seg[3] and seg[4] and not seg[5]:
                exec_count = max(exec_count, seg[2]) if mapped else seg[2]
                mapped = True

        if mapped:
            result[line] = exec_count
        if line_segs:
            wrapped = line_segs[-1]

    return result


def _enclosing_live_fn(fn_spans: Sequence[FnSpan], line: int) -> FnSpan | None:
    """Return the innermost live production `FnSpan` enclosing `line`, if any."""
    best: FnSpan | None = None
    for span in fn_spans:
        if span.live_prod and span.body_start_line <= line <= span.body_end_line:
            if best is None or (span.body_end_line - span.body_start_line) < (
                best.body_end_line - best.body_start_line
            ):
                best = span
    return best


def find_uncovered_lines(
    candidate_lines: Iterable[int],
    analysis: FileAnalysis,
    line_counts: dict[int, int],
) -> list[tuple[int, str]]:
    """Return sorted `(line, reason)` pairs for uncovered executable production lines."""
    mapped_lines = set(line_counts)
    uncovered: list[tuple[int, str]] = []

    for ln in sorted(set(candidate_lines)):
        if ln in line_counts:
            if line_counts[ln] == 0:
                uncovered.append((ln, "not executed by any property test"))
            continue

        enclosing = _enclosing_live_fn(analysis.fn_spans, ln)
        if enclosing is None or not enclosing.has_body_code:
            continue
        fn_mapped = any(
            m_ln in mapped_lines for m_ln in range(enclosing.sig_line, enclosing.body_end_line + 1)
        )
        if fn_mapped:
            continue
        in_body = (
            ln == enclosing.body_start_line
            if enclosing.body_start_line == enclosing.body_end_line
            else enclosing.body_start_line < ln < enclosing.body_end_line
        )
        if in_body:
            uncovered.append(
                (
                    ln,
                    f"inside uninstantiated function `{enclosing.name}` "
                    "(never exercised by any property test)",
                )
            )

    return uncovered


def compute_reverse_dependencies(
    packages_deps: dict[str, set[str]],
    roots: Iterable[str],
) -> list[str]:
    """Return sorted transitive reverse-dependent workspace packages for `roots`."""
    reverse_graph: dict[str, set[str]] = {}
    for pkg, deps in packages_deps.items():
        for dep in deps:
            reverse_graph.setdefault(dep, set()).add(pkg)

    seen = set(roots)
    queue = list(roots)
    consumers: set[str] = set()
    while queue:
        cur = queue.pop(0)
        for dependent in sorted(reverse_graph.get(cur, ())):
            if dependent not in seen:
                seen.add(dependent)
                consumers.add(dependent)
                queue.append(dependent)
    return sorted(consumers)


def filter_exact_property_tests(list_output: str, audited_names: frozenset[str]) -> list[str]:
    """Select exact libtest test paths whose final component is in `audited_names`."""
    if not audited_names:
        return []
    matched: list[str] = []
    for raw in list_output.splitlines():
        line = raw.strip()
        if not line.endswith(": test"):
            continue
        full_name = line[: -len(": test")]
        leaf_name = full_name.rsplit("::", 1)[-1]
        if leaf_name in audited_names:
            matched.append(full_name)
    return matched


def matches_any_glob(rel_path: str, globs: Sequence[str]) -> bool:
    """Return True if `rel_path` matches any exclusion glob from `.cargo/mutants.toml`."""
    return any(fnmatch.fnmatch(rel_path, pattern) for pattern in globs)


def is_production_source(rel_path: str) -> bool:
    """Return True if `rel_path` is a Rust source file under `crates/<pkg>/src/`."""
    parts = pathlib.PurePosixPath(rel_path).parts
    return len(parts) >= 4 and parts[0] == "crates" and parts[2] == "src" and rel_path.endswith(".rs")


def _run_cmd(
    args: Sequence[str],
    *,
    cwd: pathlib.Path,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run a subprocess capturing UTF-8 output without raising on non-zero exit."""
    return subprocess.run(args, cwd=cwd, env=env, text=True, capture_output=True, check=False)


def locate_llvm_tool(tool_name: str, repo_root: pathlib.Path) -> str:
    """Locate `llvm-cov` or `llvm-profdata` in the active rustc sysroot or PATH."""
    sysroot_res = _run_cmd(["rustc", "--print", "sysroot"], cwd=repo_root)
    vv_res = _run_cmd(["rustc", "-vV"], cwd=repo_root)
    if sysroot_res.returncode == 0 and vv_res.returncode == 0:
        sysroot = sysroot_res.stdout.strip()
        host = next(
            (ln.split("host: ", 1)[1].strip() for ln in vv_res.stdout.splitlines() if ln.startswith("host: ")),
            "",
        )
        if sysroot and host:
            candidate = pathlib.Path(sysroot) / "lib" / "rustlib" / host / "bin" / tool_name
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return str(candidate)

    found = shutil.which(tool_name)
    if found:
        return found

    raise RuntimeError(
        f"{tool_name} not found in the active rustc toolchain or PATH; "
        "install the `llvm-tools` component (`rustup component add llvm-tools` or `mise run setup`)"
    )


def load_workspace_info(repo_root: pathlib.Path) -> WorkspaceInfo:
    """Read workspace package metadata via `cargo metadata`."""
    res = _run_cmd(["cargo", "metadata", "--no-deps", "--format-version=1"], cwd=repo_root)
    if res.returncode != 0:
        raise RuntimeError(f"cargo metadata failed:\n{res.stderr.strip()}")
    meta = json.loads(res.stdout)
    workspace_names = {pkg["name"] for pkg in meta["packages"]}
    root_resolved = repo_root.resolve()

    pkg_roots: dict[str, str] = {}
    pkg_deps: dict[str, set[str]] = {}
    pkg_targets: dict[str, tuple[tuple[str, str, str], ...]] = {}
    for pkg in meta["packages"]:
        name = pkg["name"]
        manifest_dir = pathlib.Path(pkg["manifest_path"]).resolve().parent
        pkg_roots[name] = manifest_dir.relative_to(root_resolved).as_posix()
        pkg_deps[name] = {
            dep["name"] for dep in pkg.get("dependencies", []) if dep["name"] in workspace_names
        }
        targets = [
            (kind, target["name"], pathlib.Path(target["src_path"]).resolve().relative_to(root_resolved).as_posix())
            for target in pkg.get("targets", [])
            for kind in target.get("kind", [])
            if kind in ("lib", "bin", "test")
        ]
        pkg_targets[name] = tuple(targets)

    return WorkspaceInfo(pkg_roots=pkg_roots, pkg_deps=pkg_deps, pkg_targets=pkg_targets)


def owner_package_for_file(rel_path: str, pkg_roots: dict[str, str]) -> str | None:
    """Return the workspace package name owning `rel_path`."""
    best_pkg: str | None = None
    best_len = -1
    for pkg, root in pkg_roots.items():
        prefix = root + "/"
        if rel_path.startswith(prefix) and len(prefix) > best_len:
            best_pkg, best_len = pkg, len(prefix)
    return best_pkg


def target_property_names(
    repo_root: pathlib.Path,
    rel_src: str,
    analyses: dict[str, FileAnalysis],
) -> frozenset[str]:
    """Return all audited `proptest_*` names across a Cargo target's module tree."""
    names: set[str] = set()
    for mod_file in collect_target_module_files(repo_root, rel_src):
        analysis = analyses.get(mod_file)
        if analysis is not None:
            names.update(analysis.property_test_names)
    return frozenset(names)


def select_cargo_target_args(
    repo_root: pathlib.Path,
    pkg: str,
    ws: WorkspaceInfo,
    analyses: dict[str, FileAnalysis],
) -> list[str]:
    """Select `--lib`, `--bin`, and any `--test` target whose module tree defines property tests."""
    args: list[str] = []
    for kind, name, rel_src in ws.pkg_targets.get(pkg, ()):
        if kind == "lib":
            args.append("--lib")
        elif kind == "bin":
            args.extend(["--bin", name])
        elif kind == "test" and target_property_names(repo_root, rel_src, analyses):
            args.extend(["--test", name])
    return args


def _coverage_subprocess_env(cov_env: CoverageEnv) -> dict[str, str]:
    """Build subprocess environment variables for instrumented coverage test runs."""
    env = os.environ.copy()
    existing_flags = env.get("RUSTFLAGS", "").strip()
    if "-C instrument-coverage" not in existing_flags:
        env["RUSTFLAGS"] = f"{existing_flags} -C instrument-coverage".strip()
    env["CARGO_TARGET_DIR"] = str(cov_env.cov_target_dir)
    env["LLVM_PROFILE_FILE"] = str(cov_env.profraw_dir / "prof-%p-%m.profraw")
    env.setdefault("PROPTEST_RNG_SEED", "42")
    return env


def _cargo_target_flag(kind: str, name: str) -> list[str]:
    """Convert one target `(kind, name)` into its Cargo target selector flag."""
    if kind == "lib":
        return ["--lib"]
    if kind == "bin":
        return ["--bin", name]
    return ["--test", name]


def _extract_compiled_targets(
    cov_env: CoverageEnv,
    stdout: str,
) -> list[CompiledTestTarget]:
    """Parse Cargo JSON build output into compiled test target descriptors."""
    root_resolved = cov_env.repo_root.resolve()
    compiled: list[CompiledTestTarget] = []
    seen_exes: set[str] = set()
    for raw_line in stdout.splitlines():
        if not raw_line.startswith("{"):
            continue
        msg = json.loads(raw_line)
        exe = msg.get("executable")
        if msg.get("reason") != "compiler-artifact" or msg.get("profile", {}).get("test") is not True or not exe:
            continue
        if exe in seen_exes:
            continue
        seen_exes.add(exe)
        target = msg.get("target", {})
        src_path = target.get("src_path")
        if not src_path:
            continue
        rel_src = pathlib.Path(src_path).resolve().relative_to(root_resolved).as_posix()
        pkg = owner_package_for_file(rel_src, cov_env.ws.pkg_roots)
        kinds = [k for k in target.get("kind", []) if k in ("lib", "bin", "test")]
        name = target.get("name")
        if pkg is None or not kinds or not name:
            continue
        compiled.append(
            CompiledTestTarget(pkg=pkg, kind=kinds[0], name=name, rel_src=rel_src, executable=exe)
        )
    return compiled


def _build_and_run_cargo_batch(
    cov_env: CoverageEnv,
    pkg_args: Sequence[str],
    target_args: Sequence[str],
    label: str,
) -> list[str]:
    """Compile one Cargo batch with coverage and run only exact audited property tests."""
    env = _coverage_subprocess_env(cov_env)
    build_res = _run_cmd(
        ["cargo", "test", "--locked", "--no-run", "--message-format=json", *pkg_args, *target_args],
        cwd=cov_env.repo_root,
        env=env,
    )
    if build_res.returncode != 0:
        raise RuntimeError(
            f"failed to compile coverage test targets for `{label}`:\n{build_res.stderr.strip()}"
        )

    compiled = _extract_compiled_targets(cov_env, build_res.stdout)
    executables: list[str] = []
    for item in compiled:
        executables.append(item.executable)
        # Running `--list` also writes a zero-count `.profraw` so crates with zero
        # property tests still export full zero-hit line mappings in `llvm-cov`.
        list_res = _run_cmd(
            [item.executable, "--list", "--format", "terse"],
            cwd=cov_env.repo_root,
            env=env,
        )
        if list_res.returncode != 0:
            raise RuntimeError(
                f"failed to enumerate tests for `{item.pkg}` ({item.kind} {item.name}):\n"
                f"{list_res.stderr.strip()}"
            )
        audited_names = target_property_names(cov_env.repo_root, item.rel_src, cov_env.analyses)
        exact_names = filter_exact_property_tests(list_res.stdout, audited_names)
        if not exact_names:
            continue
        run_res = _run_cmd(
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                item.pkg,
                *_cargo_target_flag(item.kind, item.name),
                "--",
                "--exact",
                *exact_names,
            ],
            cwd=cov_env.repo_root,
            env=env,
        )
        if run_res.returncode != 0:
            details = (run_res.stdout + "\n" + run_res.stderr).strip()
            raise RuntimeError(f"property tests failed for `{item.pkg}`:\n{details}")

    return executables


def build_and_run_proptests_with_coverage(
    cov_env: CoverageEnv,
    packages: Sequence[str],
) -> list[str]:
    """Compile selected packages with LLVM coverage and run exact audited property tests."""
    if not packages:
        return []

    lib_only_pkgs: list[str] = []
    custom_pkgs: list[tuple[str, list[str]]] = []
    for pkg in packages:
        target_args = select_cargo_target_args(cov_env.repo_root, pkg, cov_env.ws, cov_env.analyses)
        if not target_args:
            continue
        if target_args == ["--lib"]:
            lib_only_pkgs.append(pkg)
        else:
            custom_pkgs.append((pkg, target_args))

    executables: list[str] = []
    if lib_only_pkgs:
        pkg_args = [arg for pkg in lib_only_pkgs for arg in ("-p", pkg)]
        for exe in _build_and_run_cargo_batch(
            cov_env, pkg_args, ["--lib"], ", ".join(lib_only_pkgs)
        ):
            if exe not in executables:
                executables.append(exe)

    for pkg, target_args in custom_pkgs:
        for exe in _build_and_run_cargo_batch(cov_env, ["-p", pkg], target_args, pkg):
            if exe not in executables:
                executables.append(exe)

    return executables


def export_llvm_coverage(
    cov_env: CoverageEnv,
    executables: Sequence[str],
    rel_files: Sequence[str],
) -> dict[str, dict[int, int]]:
    """Merge profraw files and export per-line execution counts for `rel_files`."""
    profraws = sorted(str(p) for p in cov_env.profraw_dir.glob("*.profraw"))
    if not profraws or not executables or not rel_files:
        return {}

    merged = cov_env.profraw_dir / "merged.profdata"
    merge_res = _run_cmd(
        [cov_env.llvm_profdata, "merge", "-sparse", *profraws, "-o", str(merged)],
        cwd=cov_env.repo_root,
    )
    if merge_res.returncode != 0:
        raise RuntimeError(f"llvm-profdata merge failed:\n{merge_res.stderr.strip()}")

    cmd = [cov_env.llvm_cov, "export", "--format=text", f"--instr-profile={merged}", executables[0]]
    for exe in executables[1:]:
        cmd.extend(["-object", exe])
    cmd.extend(["--", *rel_files])

    cov_res = _run_cmd(cmd, cwd=cov_env.repo_root)
    if cov_res.returncode != 0:
        raise RuntimeError(f"llvm-cov export failed:\n{cov_res.stderr.strip()}")

    payload = json.loads(cov_res.stdout)
    per_file: dict[str, dict[int, int]] = {}
    root_resolved = cov_env.repo_root.resolve()
    for entry in payload.get("data", []):
        for file_obj in entry.get("files", []):
            abs_path = pathlib.Path(file_obj["filename"]).resolve()
            try:
                rel = abs_path.relative_to(root_resolved).as_posix()
            except ValueError:
                continue
            per_file[rel] = compute_line_coverage_from_segments(file_obj.get("segments", []))
    return per_file


def audit_all_policies(
    repo_root: pathlib.Path,
) -> tuple[MutantsConfigAudit, dict[str, FileAnalysis], list[str]]:
    """Run all property and mutation testing static policy audits across the workspace."""
    mutants_audit = parse_mutants_toml(
        repo_root / ".cargo" / "mutants.toml",
        display_path=".cargo/mutants.toml",
    )
    analyses: dict[str, FileAnalysis] = {}
    violations: list[str] = list(mutants_audit.violations)
    crates_dir = repo_root / "crates"
    if crates_dir.is_dir():
        for rs_path in sorted(crates_dir.rglob("*.rs")):
            rel = rs_path.relative_to(repo_root).as_posix()
            analysis = analyze_rust_file(rel, rs_path.read_text(encoding="utf-8"))
            analyses[rel] = analysis
            violations.extend(analysis.mutant_violations)
            violations.extend(analysis.property_violations)
            violations.extend(analysis.noprop_violations)
    return mutants_audit, analyses, violations


def collect_diff_lines(repo_root: pathlib.Path, base_ref: str) -> dict[str, set[int]]:
    """Compute added/modified lines in Rust files since merge-base with `base_ref`."""
    verify = _run_cmd(["git", "rev-parse", "--verify", "--quiet", base_ref], cwd=repo_root)
    if verify.returncode != 0:
        raise RuntimeError(
            f"base ref `{base_ref}` not found; fetch it or set PROPTEST_DIFF_BASE / --base"
        )

    untracked = _run_cmd(
        ["git", "-c", "core.quotepath=false", "ls-files", "--others", "--exclude-standard", "--", "*.rs"],
        cwd=repo_root,
    )
    if untracked.returncode != 0:
        raise RuntimeError(f"git ls-files failed:\n{untracked.stderr.strip()}")
    untracked_files = [ln.strip() for ln in untracked.stdout.splitlines() if ln.strip()]
    if untracked_files:
        listed = "\n".join(f"  {f}" for f in untracked_files)
        raise RuntimeError(
            "untracked Rust source files are excluded from git diff:\n"
            f"{listed}\n"
            "Run `git add` (or `git add -N`) before running `mise run proptest:diff`."
        )

    mb = _run_cmd(["git", "merge-base", base_ref, "HEAD"], cwd=repo_root)
    if mb.returncode != 0:
        raise RuntimeError(f"git merge-base `{base_ref}` HEAD failed:\n{mb.stderr.strip()}")
    merge_base = mb.stdout.strip()

    diff = _run_cmd(
        [
            "git",
            "-c",
            "core.quotepath=false",
            "-c",
            "diff.mnemonicPrefix=false",
            "-c",
            "diff.noprefix=false",
            "-c",
            "diff.relative=false",
            "diff",
            "--no-ext-diff",
            "--no-color",
            "-U0",
            merge_base,
            "--",
            "*.rs",
        ],
        cwd=repo_root,
    )
    if diff.returncode != 0:
        raise RuntimeError(f"git diff failed:\n{diff.stderr.strip()}")
    return parse_unified_diff_added_lines(diff.stdout)


def _filter_changed_production_lines(
    repo_root: pathlib.Path,
    diff_lines: dict[str, set[int]],
    mutants_audit: MutantsConfigAudit,
    analyses: dict[str, FileAnalysis],
) -> dict[str, set[int]]:
    """Keep only executable, non-test, non-excluded changed production lines."""
    test_only_files = find_test_only_module_files(repo_root)
    candidate_by_file: dict[str, set[int]] = {}
    for rel, changed_lines in sorted(diff_lines.items()):
        if not is_production_source(rel):
            continue
        if rel in test_only_files or matches_any_glob(rel, mutants_audit.exclude_globs):
            continue
        analysis = analyses.get(rel)
        if analysis is None:
            continue
        filtered = {
            ln
            for ln in changed_lines
            if ln in analysis.code_lines
            and ln not in analysis.test_only_lines
            and ln not in analysis.compiled_out_lines
            and ln not in analysis.noprop_exempt_lines
        }
        if filtered:
            candidate_by_file[rel] = filtered
    return candidate_by_file


def _evaluate_uncovered(
    candidate_by_file: dict[str, set[int]],
    analyses: dict[str, FileAnalysis],
    coverage: dict[str, dict[int, int]],
) -> dict[str, list[tuple[int, str]]]:
    """Compute remaining uncovered `(line, reason)` entries per file."""
    uncovered: dict[str, list[tuple[int, str]]] = {}
    for rel, lines in sorted(candidate_by_file.items()):
        misses = find_uncovered_lines(lines, analyses[rel], coverage.get(rel, {}))
        if misses:
            uncovered[rel] = misses
    return uncovered


def _run_coverage_passes(
    cov_env: CoverageEnv,
    base_ref: str,
    candidate_by_file: dict[str, set[int]],
) -> tuple[dict[str, list[tuple[int, str]]], list[str], list[str]]:
    """Execute Pass 1 (owning crates) and Pass 2 (consuming crate fallback) coverage checks."""
    pass1_pkgs = sorted(
        {
            pkg
            for rel in candidate_by_file
            if (pkg := owner_package_for_file(rel, cov_env.ws.pkg_roots)) is not None
        }
    )
    pkgs_with_proptests = {
        pkg
        for pkg, targets in cov_env.ws.pkg_targets.items()
        if any(target_property_names(cov_env.repo_root, rel_src, cov_env.analyses) for _, _, rel_src in targets)
    }

    print(
        f"Checking property-test diff coverage against {base_ref} "
        f"(Pass 1: {', '.join(pass1_pkgs)})..."
    )
    executables = build_and_run_proptests_with_coverage(cov_env, pass1_pkgs)
    coverage = export_llvm_coverage(cov_env, executables, sorted(candidate_by_file))
    uncovered = _evaluate_uncovered(candidate_by_file, cov_env.analyses, coverage)

    pass2_pkgs: list[str] = []
    if uncovered:
        still_uncovered_pkgs = sorted(
            {
                pkg
                for rel in uncovered
                if (pkg := owner_package_for_file(rel, cov_env.ws.pkg_roots)) is not None
            }
        )
        consumers = compute_reverse_dependencies(cov_env.ws.pkg_deps, still_uncovered_pkgs)
        pass2_pkgs = [
            pkg for pkg in consumers if pkg in pkgs_with_proptests and pkg not in pass1_pkgs
        ]
        if pass2_pkgs:
            print(
                f"Uncovered lines remain after Pass 1; running consuming-crate fallback "
                f"(Pass 2: {', '.join(pass2_pkgs)})..."
            )
            for exe in build_and_run_proptests_with_coverage(cov_env, pass2_pkgs):
                if exe not in executables:
                    executables.append(exe)
            coverage = export_llvm_coverage(cov_env, executables, sorted(uncovered))
            uncovered = _evaluate_uncovered(
                {rel: candidate_by_file[rel] for rel in uncovered}, cov_env.analyses, coverage
            )

    return uncovered, pass1_pkgs, pass2_pkgs


def format_uncovered_report(
    repo_root: pathlib.Path,
    uncovered_by_file: dict[str, list[tuple[int, str]]],
    pass1_pkgs: Sequence[str],
    pass2_pkgs: Sequence[str],
) -> str:
    """Format clear file:line diagnostics for uncovered changed production lines."""
    lines_out = [
        "error: changed production code is not exercised by any property test (`proptest_*`):",
        "",
    ]
    total_lines = 0
    for rel in sorted(uncovered_by_file):
        file_lines = (repo_root / rel).read_text(encoding="utf-8").splitlines()
        for ln, reason in uncovered_by_file[rel]:
            total_lines += 1
            src = file_lines[ln - 1].rstrip() if 1 <= ln <= len(file_lines) else ""
            lines_out.append(f"  {rel}:{ln}: {reason}")
            if src:
                lines_out.append(f"    | {src}")
    lines_out.append("")
    lines_out.append(f"Summary: {total_lines} uncovered executable production line(s).")
    lines_out.append(f"  Pass 1 (owning crate proptests): {', '.join(pass1_pkgs) or '(none)'}")
    lines_out.append(f"  Pass 2 (consuming crate fallback): {', '.join(pass2_pkgs) or '(none)'}")
    lines_out.append(
        "Fix: add or extend a `proptest::proptest!` (`fn proptest_*`) test covering the changed "
        "behavior, or—strictly for non-property-testable wiring or untestable OS/error paths—"
        "annotate it with `//noprop: <reason>`."
    )
    return "\n".join(lines_out)


def run_diff_gate(repo_root: pathlib.Path, base_ref: str) -> int:
    """Run static policy audit and diff-scoped property-test coverage gate."""
    mutants_audit, analyses, violations = audit_all_policies(repo_root)
    if violations:
        print("error: property/mutation testing policy violations found:", file=sys.stderr)
        for v in violations:
            print(f"  {v}", file=sys.stderr)
        return 1

    diff_lines = collect_diff_lines(repo_root, base_ref)
    if not diff_lines:
        print(f"No changed Rust production code against {base_ref}; policy audit passed.")
        return 0

    candidate_by_file = _filter_changed_production_lines(
        repo_root, diff_lines, mutants_audit, analyses
    )
    if not candidate_by_file:
        print(
            f"No executable changed production Rust code against {base_ref} "
            "(only tests, docs, comments, or annotated exclusions); policy audit passed."
        )
        return 0

    ws = load_workspace_info(repo_root)
    llvm_profdata = locate_llvm_tool("llvm-profdata", repo_root)
    llvm_cov = locate_llvm_tool("llvm-cov", repo_root)

    base_target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR") or (repo_root / "target"))
    if not base_target.is_absolute():
        base_target = (repo_root / base_target).resolve()
    cov_target_dir = base_target / "proptest-cov"

    with tempfile.TemporaryDirectory(prefix="holo-proptest-cov-") as tmp_str:
        cov_env = CoverageEnv(
            repo_root=repo_root,
            ws=ws,
            analyses=analyses,
            llvm_profdata=llvm_profdata,
            llvm_cov=llvm_cov,
            profraw_dir=pathlib.Path(tmp_str),
            cov_target_dir=cov_target_dir,
        )
        uncovered, pass1_pkgs, pass2_pkgs = _run_coverage_passes(cov_env, base_ref, candidate_by_file)

    if uncovered:
        print(
            format_uncovered_report(repo_root, uncovered, pass1_pkgs, pass2_pkgs),
            file=sys.stderr,
        )
        return 1

    checked_count = sum(len(lines) for lines in candidate_by_file.values())
    print(
        f"Property-test diff coverage passed ({checked_count} changed production line(s) across "
        f"{len(candidate_by_file)} file(s))."
    )
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    """CLI entrypoint."""
    parser = argparse.ArgumentParser(
        description="Enforce property-test diff coverage and testing policy for holo."
    )
    parser.add_argument(
        "--base",
        default=os.environ.get("PROPTEST_DIFF_BASE", "origin/main"),
        help="Base git ref for diff calculation (default: PROPTEST_DIFF_BASE or origin/main)",
    )
    parser.add_argument(
        "--audit-only",
        action="store_true",
        help="Run only static property/mutation policy checks without coverage execution",
    )
    args = parser.parse_args(argv)

    root_res = _run_cmd(["git", "rev-parse", "--show-toplevel"], cwd=pathlib.Path.cwd())
    if root_res.returncode != 0:
        print(f"error: failed to locate git repository root: {root_res.stderr.strip()}", file=sys.stderr)
        return 1
    repo_root = pathlib.Path(root_res.stdout.strip()).resolve()

    try:
        if args.audit_only:
            _, _, violations = audit_all_policies(repo_root)
            if violations:
                print("error: property/mutation testing policy violations found:", file=sys.stderr)
                for v in violations:
                    print(f"  {v}", file=sys.stderr)
                return 1
            print("Property/mutation policy audit passed.")
            return 0

        return run_diff_gate(repo_root, args.base)
    except RuntimeError as err:
        print(f"error: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
