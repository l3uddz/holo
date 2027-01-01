#!/usr/bin/env python3
"""Unit and regression tests for `scripts/proptest-diff.py` and `.githooks/pre-push`."""

from __future__ import annotations

import importlib.util
import io
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "proptest-diff.py"
PRE_PUSH_HOOK = REPO_ROOT / ".githooks" / "pre-push"


def _load_gate_module():
    spec = importlib.util.spec_from_file_location("proptest_diff", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


gate = _load_gate_module()


def _isolated_git_env() -> dict[str, str]:
    return {
        **os.environ,
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "Test",
        "GIT_AUTHOR_EMAIL": "test@example.com",
        "GIT_COMMITTER_NAME": "Test",
        "GIT_COMMITTER_EMAIL": "test@example.com",
    }


def _git(repo: pathlib.Path, *args: str) -> str:
    res = subprocess.run(
        ["git", *args],
        cwd=repo,
        env=_isolated_git_env(),
        text=True,
        capture_output=True,
        check=True,
    )
    return res.stdout.strip()


class TestRustLexerAndCfg(unittest.TestCase):
    """Verify Rust tokenization, integer literal parsing, and 3-valued `#[cfg(...)]` evaluation."""

    def test_ignores_annotations_inside_strings_raw_strings_and_nested_comments(self) -> None:
        source = '''
pub fn sample<'a>(input: &'a str) -> &'a str {
    let a = "//noprop";
    let b = r#"//nomutant #[ignore]"#;
    let c = br##"proptest! { fn bad() {} }"##;
    let d = '"';
    let e = '\\'';
    /* outer /* nested //noprop */ still comment */
    input
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.property_violations, ())
        self.assertEqual(analysis.noprop_violations, ())
        self.assertEqual(analysis.mutant_violations, ())

    def test_parse_rust_int_literal_handles_radices_underscores_and_suffixes(self) -> None:
        cases = [
            ("0", 0),
            ("0u32", 0),
            ("0_0_usize", 0),
            ("0x0", 0),
            ("0x0_u64", 0),
            ("0b0000", 0),
            ("0o0", 0),
            ("0x100", 256),
            ("0x10u32", 16),
            ("64u32", 64),
            ("1_000", 1000),
            ("0b10_u8", 2),
        ]
        for literal, expected in cases:
            with self.subTest(literal=literal):
                self.assertEqual(gate.parse_rust_int_literal(literal), expected)

    def test_cfg_test_only_distinguishes_test_hooks_and_not_test(self) -> None:
        source = '''
#[cfg(not(test))]
pub fn prod_only() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    fn helper() -> u32 {
        2
    }
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn hook() -> u32 {
    3
}

#[cfg(all(debug_assertions, any(test, feature = "test-hooks")))]
fn debug_hook() -> u32 {
    4
}

#[cfg(not(debug_assertions))]
fn release_only() -> u32 {
    5
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertNotIn(3, analysis.test_only_lines)
        self.assertNotIn(4, analysis.test_only_lines)
        self.assertNotIn(4, analysis.compiled_out_lines)
        self.assertIn(8, analysis.test_only_lines)
        self.assertIn(10, analysis.test_only_lines)
        self.assertIn(15, analysis.test_only_lines)
        self.assertIn(16, analysis.test_only_lines)
        self.assertIn(20, analysis.test_only_lines)
        self.assertIn(21, analysis.test_only_lines)
        self.assertNotIn(25, analysis.test_only_lines)
        self.assertIn(25, analysis.compiled_out_lines)
        self.assertIn(26, analysis.compiled_out_lines)

    def test_inner_cfg_test_excludes_whole_file(self) -> None:
        source = '''#![cfg(test)]

pub fn only_for_tests() -> u32 {
    7
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/fake.rs", source)
        self.assertIn(3, analysis.test_only_lines)
        self.assertIn(4, analysis.test_only_lines)

    def test_find_test_only_module_files_carries_inline_and_nested_scopes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            src = root / "crates" / "demo" / "src"
            (src / "tests" / "helper").mkdir(parents=True)
            (src / "real").mkdir(parents=True)
            (src / "lib.rs").write_text(
                (
                    'mod real;\n'
                    '#[cfg(test)]\nmod fake;\n'
                    '#[cfg(any(test, feature = "test-hooks"))]\nmod hooks;\n'
                    '#[cfg(test)]\nmod tests {\n    mod helper;\n}\n'
                ),
                encoding="utf-8",
            )
            (src / "real.rs").write_text('#[cfg(test)]\nmod nested;\n', encoding="utf-8")
            (src / "fake.rs").write_text("pub fn f() {}\n", encoding="utf-8")
            (src / "hooks.rs").write_text("pub fn h() {}\n", encoding="utf-8")
            (src / "real" / "nested.rs").write_text("pub fn n() {}\n", encoding="utf-8")
            (src / "tests" / "helper.rs").write_text("mod leaf;\npub fn x() {}\n", encoding="utf-8")
            (src / "tests" / "helper" / "leaf.rs").write_text("pub fn y() {}\n", encoding="utf-8")

            found = gate.find_test_only_module_files(root)
            self.assertEqual(
                found,
                {
                    "crates/demo/src/fake.rs",
                    "crates/demo/src/hooks.rs",
                    "crates/demo/src/real/nested.rs",
                    "crates/demo/src/tests/helper.rs",
                    "crates/demo/src/tests/helper/leaf.rs",
                },
            )

    def test_explicit_path_resolves_relative_to_declaring_file_and_keeps_shared_prod_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            src = root / "crates" / "demo" / "src"
            (src / "tests").mkdir(parents=True)
            (src / "lib.rs").write_text(
                (
                    'mod parent;\n'
                    'mod shared;\n'
                    '#[cfg(test)]\n'
                    'mod tests {\n'
                    '    #[path = "../shared.rs"]\n'
                    '    mod same;\n'
                    '}\n'
                ),
                encoding="utf-8",
            )
            (src / "parent.rs").write_text(
                '#[cfg(test)]\n#[path = "helper.rs"]\nmod tests;\n',
                encoding="utf-8",
            )
            (src / "helper.rs").write_text("pub fn test_only_helper() {}\n", encoding="utf-8")
            (src / "shared.rs").write_text("pub fn prod_fn() -> u32 { 1 }\n", encoding="utf-8")

            found = gate.find_test_only_module_files(root)
            self.assertIn("crates/demo/src/helper.rs", found)
            self.assertNotIn("crates/demo/src/shared.rs", found)


class TestEscapeHatchAnnotations(unittest.TestCase):
    """Verify auditable `//noprop`, `//nomutant`, and `.cargo/mutants.toml` rules."""

    def test_noprop_inline_and_item_attachment(self) -> None:
        source = '''pub fn demo(flag: bool) -> u32 {
    let x = 1; //noprop: OS-specific probe wiring
    //noprop: only reachable on ENOSPC from kernel write
    if flag {
        return 2;
    } else {
        return 3;
    }
}

//noprop: CLI entrypoint dispatch to external process
/// Runs wiring.
#[allow(dead_code)]
pub fn wiring() -> u32 {
    let a = 1;
    a + 1
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.noprop_violations, ())
        self.assertIn(2, analysis.noprop_exempt_lines)
        self.assertNotIn(1, analysis.noprop_exempt_lines)
        for ln in range(3, 9):
            self.assertIn(ln, analysis.noprop_exempt_lines)
        for ln in range(11, 18):
            self.assertIn(ln, analysis.noprop_exempt_lines)

    def test_noprop_match_arm_attachment(self) -> None:
        source = '''pub fn pick(x: u8) -> u8 {
    match x {
        0 => 10,
        //noprop: kernel ioctl fallback arm
        1 => 20,
        _ => 30,
    }
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.noprop_violations, ())
        self.assertNotIn(3, analysis.noprop_exempt_lines)
        self.assertIn(5, analysis.noprop_exempt_lines)
        self.assertNotIn(6, analysis.noprop_exempt_lines)

    def test_noprop_return_if_else_exempts_both_branches(self) -> None:
        source = '''pub fn pick(flag: bool) -> u32 {
    //noprop: kernel signal dispatch branches
    return if flag {
        1
    } else {
        2
    };
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.noprop_violations, ())
        for ln in range(2, 8):
            self.assertIn(ln, analysis.noprop_exempt_lines)
        # Neither branch should remain a candidate after filtering.
        remaining = {
            ln
            for ln in range(3, 8)
            if ln in analysis.code_lines and ln not in analysis.noprop_exempt_lines
        }
        self.assertEqual(remaining, set())

    def test_rejects_bare_empty_dangling_and_block_noprop(self) -> None:
        cases = [
            "pub fn a() {\n    let x = 1; //noprop\n}\n",
            "pub fn a() {\n    let x = 1; //noprop:\n}\n",
            "pub fn a() {\n    let x = 1; //noprop:   \n}\n",
            "pub fn a() {\n    let x = 1; //noprop: ---\n}\n",
            "pub fn a() {\n    let x = 1; //noprop missing colon\n}\n",
            "//noprop: detached from item\n\npub fn a() {}\n",
            "pub fn a() {}\n//noprop: at eof\n",
            "pub fn a() { /* noprop: block comment */ }\n",
        ]
        for idx, source in enumerate(cases):
            with self.subTest(case=idx):
                analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
                self.assertTrue(
                    analysis.noprop_violations,
                    f"expected noprop violation for case {idx}:\n{source}",
                )

    def test_nomutant_and_mutants_skip_rules_including_dangling(self) -> None:
        valid = '''//nomutant: untestable kernel EIO branch
#[mutants::skip]
pub fn ok1() {}

#[mutants::skip] //nomutant:replace equivalent on x86_64-linux
pub fn ok2() {}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", valid)
        self.assertEqual(analysis.mutant_violations, ())

        invalid_cases = {
            "bare": "pub fn a() {} //nomutant\n",
            "empty_colon": "pub fn a() {} //nomutant:\n",
            "type_without_reason": "pub fn a() {} //nomutant:replace\n",
            "skip_without_reason": "#[mutants::skip]\npub fn a() {}\n",
            "blank_line_gap": "//nomutant: detached by blank line\n\n#[mutants::skip]\npub fn a() {}\n",
            "cfg_attr_skip_without_reason": "#[cfg_attr(test, mutants::skip)]\npub fn a() {}\n",
            "dangling_eof": "pub fn a() {}\n//nomutant: untestable OS branch\n",
            "dangling_on_plain_fn": "//nomutant: untestable OS branch\npub fn a() {}\n",
            "dangling_inline_before_skip": (
                "fn a() {} //nomutant: untestable OS branch\n"
                "#[mutants::skip] //nomutant: untestable kernel branch\n"
                "fn b() {}\n"
            ),
        }
        for name, source in invalid_cases.items():
            with self.subTest(case=name):
                res = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
                self.assertTrue(
                    res.mutant_violations,
                    f"expected mutant violation for `{name}`:\n{source}",
                )

    def test_mutants_toml_reason_enforcement_including_quoted_keys(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            toml_path = pathlib.Path(tmp) / "mutants.toml"

            toml_path.write_text(
                '''
exclude_globs = [
    # Debug-only test seam.
    "crates/holo-sys/src/btrfs_fake.rs",
]
"exclude_re" = [
    "foo", # inline reason explaining equivalence
]
''',
                encoding="utf-8",
            )
            ok = gate.parse_mutants_toml(toml_path, display_path=".cargo/mutants.toml")
            self.assertEqual(ok.violations, ())
            self.assertEqual(ok.exclude_globs, ("crates/holo-sys/src/btrfs_fake.rs",))
            self.assertEqual(ok.exclude_re, ("foo",))

            toml_path.write_text(
                '''
"exclude_globs" = ["crates/a/src/unreasoned.rs"]
'exclude_re' = [
    # Reason separated by blank line does not attach.

    "^crates/b/src/lib.rs:1:1: foo$",
    #
    "^crates/c/src/lib.rs:1:1: bar$",
]
''',
                encoding="utf-8",
            )
            bad = gate.parse_mutants_toml(toml_path, display_path=".cargo/mutants.toml")
            self.assertEqual(bad.exclude_globs, ("crates/a/src/unreasoned.rs",))
            self.assertEqual(len(bad.violations), 3)
            self.assertTrue(all(v.startswith(".cargo/mutants.toml:") for v in bad.violations))


class TestPropertyInventoryAudit(unittest.TestCase):
    """Verify detection of unregistered, skipped, disabled, zero-case, and fake property tests."""

    def test_accepts_valid_proptest_blocks_hex_cases_and_runner_run(self) -> None:
        source = '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #![proptest_config(ProptestConfig { cases: 0x100, ..Default::default() })]
        #[test]
        fn proptest_valid_one(x in 0u32..100) {
            assert!(x < 100);
        }
    }

    proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(64u32))]
        #[test]
        fn proptest_valid_two(flag in proptest::bool::ANY) {
            assert!(flag || !flag);
        }
    }

    #[test]
    fn proptest_runner_direct() {
        let mut runner = proptest::test_runner::TestRunner::default();
        runner.run(&(0u32..10), |x| {
            assert!(x < 10);
            Ok(())
        }).unwrap();
    }

    #[test]
    fn proptest_runner_chained() {
        TestRunner::default().run(&(0u32..10), |_| Ok(())).unwrap();
    }

    #[test]
    fn proptest_runner_tuple_binding() {
        let (mut runner, strategy) = (TestRunner::default(), 0u32..10);
        runner.run(&strategy, |_| Ok(())).unwrap();
    }
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.property_violations, ())
        self.assertEqual(
            analysis.property_test_names,
            frozenset({
                "proptest_valid_one",
                "proptest_valid_two",
                "proptest_runner_direct",
                "proptest_runner_chained",
                "proptest_runner_tuple_binding",
            }),
        )

    def test_rejects_unregistered_ignored_disabled_zero_cases_and_fake_proptests(self) -> None:
        cases = {
            "unprefixed": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        fn missing_prefix(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "ignored_inside": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        #[ignore = "slow"]
        fn proptest_skipped(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "cfg_attr_ignore": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        #[cfg_attr(unix, ignore)]
        fn proptest_skipped_cfg(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "empty_params": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        fn proptest_no_inputs() { assert!(true); }
    }
}
''',
            "zero_cases_plain": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #![proptest_config(ProptestConfig::with_cases(0))]
        #[test]
        fn proptest_zero(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "zero_cases_suffixed": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #![proptest_config(Config::with_cases(0u32))]
        #[test]
        fn proptest_zero_u32(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "zero_cases_hex_field": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #![proptest_config(Config { cases: 0x0_u32, ..Default::default() })]
        #[test]
        fn proptest_zero_hex(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "fake_unit_test_with_prefix": '''#[cfg(test)]
mod tests {
    #[test]
    fn proptest_fake() { assert_eq!(1 + 1, 2); }
}
''',
            "runner_constructed_never_run": '''#[cfg(test)]
mod tests {
    #[test]
    fn proptest_runner_unused() {
        let _runner = proptest::test_runner::TestRunner::default();
        other_thing.run(1, 2);
    }
}
''',
            "tuple_runner_wrong_var_called": '''#[cfg(test)]
mod tests {
    #[test]
    fn proptest_tuple_wrong_receiver() {
        let (_runner, strategy) = (TestRunner::default(), 0u32..10);
        strategy.run(1, 2);
    }
}
''',
            "compiled_out_macro": '''#[cfg(test)]
mod tests {
    #[cfg(any())]
    proptest::proptest! {
        #[test]
        fn proptest_disabled(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "compiled_out_fn_inside_macro": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[cfg(any())]
        #[test]
        fn proptest_disabled_inner(x in 0u32..10) { assert!(x < 10); }
    }
}
''',
            "compiled_out_standalone_fn": '''#[cfg(test)]
mod tests {
    #[cfg(any())]
    #[test]
    fn proptest_disabled_standalone() {
        TestRunner::default().run(&(0u32..10), |_| Ok(())).unwrap();
    }
}
''',
        }
        for name, source in cases.items():
            with self.subTest(case=name):
                analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
                self.assertTrue(
                    analysis.property_violations,
                    f"expected property violation for `{name}`",
                )
                self.assertEqual(analysis.property_test_names, frozenset())


class TestDiffCoverageTargetsAndGraph(unittest.TestCase):
    """Verify diff decoding, LLVM segment stats, target module trees, and exact filtering."""

    def test_parse_unified_diff_decodes_quoted_octal_utf8_paths(self) -> None:
        diff = '''diff --git "a/crates/demo/src/caf\\303\\251.rs" "b/crates/demo/src/caf\\303\\251.rs"
index 111..222 100644
--- "a/crates/demo/src/caf\\303\\251.rs"
+++ "b/crates/demo/src/caf\\303\\251.rs"
@@ -1,0 +2,2 @@
+pub fn f() -> u32 {
+    1
diff --git a/crates/demo/src/deleted.rs b/crates/demo/src/deleted.rs
deleted file mode 100644
--- a/crates/demo/src/deleted.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-fn gone() {}
'''
        parsed = gate.parse_unified_diff_added_lines(diff)
        self.assertEqual(parsed, {"crates/demo/src/café.rs": {2, 3}})

    def test_compute_line_coverage_from_segments(self) -> None:
        segments = [
            [10, 5, 256, True, True, False],
            [10, 40, 0, True, True, False],
            [10, 41, 0, False, False, False],
            [11, 1, 0, True, False, True],
            [12, 5, 0, True, True, False],
            [12, 30, 0, False, False, False],
            [20, 1, 5, True, True, False],
            [22, 2, 0, False, False, False],
        ]
        counts = gate.compute_line_coverage_from_segments(segments)
        self.assertEqual(counts[10], 256)
        self.assertNotIn(11, counts)
        self.assertEqual(counts[12], 0)
        self.assertEqual(counts[20], 5)
        self.assertEqual(counts[21], 5)
        self.assertEqual(counts[22], 5)

    def test_find_uncovered_lines_catches_zero_and_uninstantiated_generic_fn(self) -> None:
        source = '''pub struct Data {
    pub value: u32,
}

pub fn concrete(x: u32) -> u32 {
    if x == 0 {
        return 1;
    }
    x + 1
}

pub fn uncalled_generic<T>(x: T) -> T {
    x
}

pub fn single_line_generic<T>(x: T) -> T { x }
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        line_counts = {5: 10, 6: 10, 7: 0, 9: 10}
        uncovered = gate.find_uncovered_lines(
            candidate_lines=[1, 2, 6, 7, 9, 13, 16],
            analysis=analysis,
            line_counts=line_counts,
        )
        self.assertEqual([ln for ln, _ in uncovered], [7, 13, 16])

    def test_integration_target_selected_when_child_module_has_proptests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            tests_dir = root / "crates" / "demo" / "tests"
            (tests_dir / "cases").mkdir(parents=True)
            (root / "crates" / "demo" / "src").mkdir(parents=True)
            (root / "crates" / "demo" / "src" / "lib.rs").write_text("pub fn f() {}\n", encoding="utf-8")
            (tests_dir / "properties.rs").write_text("mod cases;\n", encoding="utf-8")
            (tests_dir / "cases" / "mod.rs").write_text(
                "proptest::proptest! {\n    #[test]\n    fn proptest_child_case(x in 0u32..5) { assert!(x < 5); }\n}\n",
                encoding="utf-8",
            )
            analyses = {
                "crates/demo/src/lib.rs": gate.analyze_rust_file("crates/demo/src/lib.rs", "pub fn f() {}\n"),
                "crates/demo/tests/properties.rs": gate.analyze_rust_file(
                    "crates/demo/tests/properties.rs", "mod cases;\n"
                ),
                "crates/demo/tests/cases/mod.rs": gate.analyze_rust_file(
                    "crates/demo/tests/cases/mod.rs",
                    (tests_dir / "cases" / "mod.rs").read_text(encoding="utf-8"),
                ),
            }
            ws = gate.WorkspaceInfo(
                pkg_roots={"demo": "crates/demo"},
                pkg_deps={"demo": set()},
                pkg_targets={
                    "demo": (
                        ("lib", "demo", "crates/demo/src/lib.rs"),
                        ("test", "properties", "crates/demo/tests/properties.rs"),
                    )
                },
            )
            args = gate.select_cargo_target_args(root, "demo", ws, analyses)
            self.assertEqual(args, ["--lib", "--test", "properties"])
            self.assertEqual(
                gate.target_property_names(root, "crates/demo/tests/properties.rs", analyses),
                frozenset({"proptest_child_case"}),
            )

    def test_filter_exact_property_tests_ignores_proptest_module_prefix(self) -> None:
        listed = "\n".join(
            [
                "proptest_helpers::ordinary_unit_test: test",
                "tests::proptest_real_property: test",
                "tests::plain_unit_test: test",
                "tests::proptest_real_property_bench: benchmark",
            ]
        )
        matched = gate.filter_exact_property_tests(listed, frozenset({"proptest_real_property"}))
        self.assertEqual(matched, ["tests::proptest_real_property"])

    def test_reverse_dependencies_finds_transitive_consumers(self) -> None:
        deps = {
            "holo-sys": set(),
            "holo-docker-core": {"holo-sys"},
            "holo-docker": {"holo-docker-core"},
            "holo-http": set(),
            "holo": {"holo-docker", "holo-http"},
        }
        self.assertEqual(
            gate.compute_reverse_dependencies(deps, ["holo-sys"]),
            ["holo", "holo-docker", "holo-docker-core"],
        )


class TestRepositoryAndEndToEndGates(unittest.TestCase):
    """Integration checks on the real repository, `.githooks/pre-push`, and exact coverage."""

    def test_repository_audit_passes_cleanly(self) -> None:
        _, _, violations = gate.audit_all_policies(REPO_ROOT)
        self.assertEqual(violations, [])

    def test_pre_push_hook_skips_delete_only_pushes(self) -> None:
        self.assertTrue(PRE_PUSH_HOOK.is_file())
        self.assertTrue(os.access(PRE_PUSH_HOOK, os.X_OK))
        zero = "0" * 40
        res = subprocess.run(
            [str(PRE_PUSH_HOOK), "origin", "https://example.com/repo.git"],
            cwd=REPO_ROOT,
            input=f"(delete) {zero} refs/heads/old-branch {'a' * 40}\n",
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stderr)

    def test_pre_push_hook_rejects_non_head_oid_and_dirty_worktree(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = pathlib.Path(tmp)
            _git(repo, "init", "-b", "main")
            (repo / "scripts").mkdir()
            (repo / ".githooks").mkdir()
            (repo / "scripts" / "proptest-diff.py").write_text(
                SCRIPT_PATH.read_text(encoding="utf-8"), encoding="utf-8"
            )
            hook = repo / ".githooks" / "pre-push"
            hook.write_text(PRE_PUSH_HOOK.read_text(encoding="utf-8"), encoding="utf-8")
            hook.chmod(0o755)
            src = repo / "crates" / "demo" / "src"
            src.mkdir(parents=True)
            lib_rs = src / "lib.rs"
            lib_rs.write_text("pub fn ok() -> u32 { 1 }\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "init")
            main_oid = _git(repo, "rev-parse", "HEAD")

            # Commit a policy violation on a topic branch, then switch back to `main`.
            _git(repo, "checkout", "-b", "topic")
            lib_rs.write_text("//noprop\npub fn ok() -> u32 { 1 }\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "bad annotation")
            topic_oid = _git(repo, "rev-parse", "HEAD")
            _git(repo, "checkout", "main")

            env = {**_isolated_git_env(), "PROPTEST_DIFF_BASE": "main"}
            non_head = subprocess.run(
                [str(hook), "origin", "https://example.com/repo.git"],
                cwd=repo,
                env=env,
                input=f"refs/heads/topic {topic_oid} refs/heads/topic {'0' * 40}\n",
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(non_head.returncode, 0)
            self.assertIn("pre-push gate checks HEAD", non_head.stderr)

            # On topic with worktree reverted to base, dirty check must still fail closed.
            _git(repo, "checkout", "topic")
            lib_rs.write_text("pub fn ok() -> u32 { 1 }\n", encoding="utf-8")
            dirty = subprocess.run(
                [str(hook), "origin", "https://example.com/repo.git"],
                cwd=repo,
                env=env,
                input=f"refs/heads/topic {topic_oid} refs/heads/topic {'0' * 40}\n",
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(dirty.returncode, 0)
            self.assertIn("clean worktree", dirty.stderr)

            # Pushing clean HEAD on main passes the hook cleanly.
            _git(repo, "checkout", "--", "crates/demo/src/lib.rs")
            _git(repo, "checkout", "main")
            clean = subprocess.run(
                [str(hook), "origin", "https://example.com/repo.git"],
                cwd=repo,
                env=env,
                input=f"refs/heads/main {main_oid} refs/heads/main {'0' * 40}\n",
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(clean.returncode, 0, clean.stderr)

    def test_collect_diff_lines_rejects_untracked_rs_and_tracks_changes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = pathlib.Path(tmp)
            _git(repo, "init", "-b", "main")
            src = repo / "crates" / "demo" / "src"
            src.mkdir(parents=True)
            lib_rs = src / "lib.rs"
            lib_rs.write_text("pub fn a() -> u32 {\n    1\n}\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "init")
            _git(repo, "checkout", "-b", "feat")

            untracked = src / "extra.rs"
            untracked.write_text("pub fn b() -> u32 { 2 }\n", encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "untracked Rust source files"):
                gate.collect_diff_lines(repo, "main")
            untracked.unlink()

            lib_rs.write_text("pub fn a() -> u32 {\n    42\n}\n", encoding="utf-8")
            self.assertEqual(gate.collect_diff_lines(repo, "main"), {"crates/demo/src/lib.rs": {2}})

    def test_ordinary_test_in_proptest_named_module_does_not_satisfy_coverage(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = pathlib.Path(tmp)
            _git(repo, "init", "-b", "main")
            (repo / "rust-toolchain.toml").write_text(
                (REPO_ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            (repo / "Cargo.toml").write_text(
                '[workspace]\nresolver = "2"\nmembers = ["crates/demo"]\n',
                encoding="utf-8",
            )
            crate_dir = repo / "crates" / "demo"
            (crate_dir / "src").mkdir(parents=True)
            (crate_dir / "Cargo.toml").write_text(
                '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2021"\n',
                encoding="utf-8",
            )
            (repo / "Cargo.lock").write_text(
                'version = 4\n\n[[package]]\nname = "demo"\nversion = "0.1.0"\n',
                encoding="utf-8",
            )
            lib_rs = crate_dir / "src" / "lib.rs"
            lib_rs.write_text("pub fn target(x: u32) -> u32 {\n    x\n}\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "init")

            # Change production code and cover it ONLY via `proptest_helpers::ordinary_unit_test`.
            lib_rs.write_text(
                '''pub fn target(x: u32) -> u32 {
    x + 1
}

#[cfg(test)]
mod proptest_helpers {
    #[test]
    fn ordinary_unit_test() {
        assert_eq!(super::target(1), 2);
    }
}
''',
                encoding="utf-8",
            )
            stdout_buf = io.StringIO()
            stderr_buf = io.StringIO()
            with redirect_stdout(stdout_buf), redirect_stderr(stderr_buf):
                rc = gate.run_diff_gate(repo, "main")
            self.assertEqual(rc, 1, f"expected failure when only ordinary unit test ran:\n{stdout_buf.getvalue()}")
            self.assertIn("crates/demo/src/lib.rs:2:", stderr_buf.getvalue())

    def test_format_uncovered_report_includes_file_line_and_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            target = root / "crates" / "demo" / "src" / "lib.rs"
            target.parent.mkdir(parents=True)
            target.write_text("pub fn f() -> u32 {\n    99\n}\n", encoding="utf-8")
            report = gate.format_uncovered_report(
                root,
                {"crates/demo/src/lib.rs": [(2, "not executed by any property test")]},
                ["demo"],
                ["holo"],
            )
            self.assertIn("crates/demo/src/lib.rs:2:", report)
            self.assertIn("99", report)
            self.assertIn("Pass 1 (owning crate proptests): demo", report)
            self.assertIn("Pass 2 (consuming crate fallback): holo", report)
            self.assertIn("//noprop: <reason>", report)


if __name__ == "__main__":
    unittest.main()
