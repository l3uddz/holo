# Design

## Context

`crates/holo-templates/src/repos.rs` and `render.rs` already enforce two Docker-free guards on community templates: `check_no_include_raw` / `check_no_include_rendered` (blocking top-level `include` and disallowing BOMs, bare CR/NEL/LS/PS, multi-document YAML, and non-allow-listed column-0 syntax) and `check_controller` (blocking `holo.ingress.controller`, verbatim `!<...>` tags, and `%`-decoded `!!binary` tags via stateless `decode_yaml_escapes` and `check_forbidden_tags`). However, service-level `extends` (such as `extends: { file: ../../infra/caddy/compose.yml, service: caddy }`) currently passes the Docker-free render/update path and can even pull an absolute host file on Compose-checked paths. See `proposal.md` for motivation and non-goals.

## Goals / Non-Goals

**Goals:**
- Refuse every YAML 1.2 / Docker Compose spelling of `extends` (both external `extends.file` and same-file `extends`) in community templates across all six template commands (`templates` for raw text; `templates check`, `templates render`, `new`, `configure`, and `holo update` for raw and rendered text) before writing files or invoking Compose.
- Add zero new third-party dependencies (reusing the proven stateless `decode_yaml_escapes` + `check_forbidden_tags` foundation in `repos.rs`).
- Keep unquoted comments (without quotes on the same line) and ordinary prose/command strings where `extends` is surrounded by words valid.

**Non-Goals:**
- Blocking `extends` in non-template (hand-written) stack Compose files or `compose.local.yml`.
- Allowing same-file `extends` (community template authors can use standard YAML anchors `x-common: &common` + `<<: *common` instead).
- Adding a third-party YAML parser crate.

## Decisions

### 1. Stateless Docker-free `check_no_extends` in `crates/holo-templates/src/repos.rs`
- **Why this is sound given existing guards**:
  - `check_bom_and_breaks` already refuses UTF-8 BOMs and bare CR/NEL/LS/PS line breaks.
  - `check_no_include_rendered` already refuses `%` at column 0 on rendered text, so `%TAG` directives (such as `%TAG !e! tag:yaml.org,2002:` followed by `!e!binary ZXh0ZW5kcw==`) cannot introduce named tag handles. This soundness dependency on `check_no_include_rendered` is pinned by a unit test in `render.rs`.
  - `check_forbidden_tags` already refuses every verbatim `!<...>` tag and every `!`-token that percent-decodes to `!!binary`.
  - Docker Compose never interpolates YAML mapping keys (confirmed against Compose v5.8.1: `"${A:-extends}"` and aliased `*k` holding `"${A:-extends}"` fail schema validation as literal `${A:-extends}`).
  - In YAML 1.2, without `!!binary`/`!<...>` tags or `%TAG`, line folding in plain, single-quoted, literal (`|`), and folded (`>`) scalars inserts spaces or newlines and can never join `ext` + `ends` without whitespace. Only double-quoted YAML 1.2 escapes (`\x`, `\u`, `\U`, `\\`, `\"`, `\<LF><ws>`, `\<CRLF><ws>`, etc.) can construct `"extends"` from non-contiguous bytes, and `decode_yaml_escapes` (already verified for tight-window malformed escapes) decodes all of them in a single pass.
- **Exact matching rule (`has_extends_scalar(text: &str) -> bool`)**:
  Run on both `text` and `decode_yaml_escapes(text)`. For every byte offset `pos` where the substring `"extends"` occurs:
  1. **Quoted scalar form**: Immediately preceded by `"` and immediately followed by `"`, OR immediately preceded by `'` and immediately followed by `'` (catches `"extends":`, `'extends':`, `"extends"\t:`, `"ext\x65nds":`, `"ext\\\n  ends":`, `{"K":"extends"}`, `&k "ext\x65nds"`, tight-window incomplete escapes before `"\x65xtends"`, etc.). Never skipped by the comment rule below.
  2. **Plain or block scalar form**:
     - **Unquoted comment skip (`in_unquoted_comment`)**: Let `line_before` be the slice from the preceding `\n` (or start of string) up to `pos`. Skip rule 2 when `line_before` contains neither `"` nor `'` AND has `#` at index 0 or immediately after a space or tab (`line_before.starts_with('#') || line_before.contains(" #") || line_before.contains("\t#")`). Soundness proof: without `"` or `'` in `line_before`, a line cannot open or close a quoted string before `pos`; in normal YAML block/flow state (or plain scalar) `<sol/ws>#` always begins a comment to end-of-line, and inside an already-open multiline quoted or block scalar the `#` is literal content so the scalar contains `#` and can never equal `"extends"`. Any line containing `"` or `'` before `pos` (such as multiline `{"hello\n  # world": &k extends}` or `{"a # b": &k extends}`) does not skip and is rejected; unspaced `#` (such as `{foo#bar: &k extends}`) also does not skip and is rejected.
     - **Valid left boundary**: Immediately preceded by start-of-string, `\n`, `[`, `{`, `,`, `:`, OR one or more spaces/tabs that are themselves immediately preceded by:
       - start-of-string or `\n` (line indentation: catches `  extends:`, `  extends` in `|-`/`>-` block scalars, multiline `?\n  extends`, and `&k\n  extends`),
       - `-`, `?`, `:`, `[`, `{`, `,` (catches `- extends`, `-\textends`, `? extends`, `?\textends`, `{? extends: ...}`, `k: extends`, `[ extends ]`, `{a: 1, extends: ...}`), OR
       - an `&<anchor>` or `!<tag>` token (a non-empty run of non-whitespace/non-flow-indicator bytes starting with `&` or `!`, catching `&k extends`, `!!str extends`, `&a !!str extends`).
     - **Valid right boundary**: Immediately followed by end-of-string, `\r`, `\n`, `:`, `,`, `]`, `}`, OR one or more spaces/tabs followed by end-of-string, `\r`, `\n`, `:`, `,`, `]`, `}`, or `#` (catches `extends:`, `extends\t:`, `extends # comment`, `extends\n`, `[extends]`, `{a:extends}`).
- **Raw vs rendered call sites**:
  - **Raw check (`check_no_extends_raw`)** in `repos::read_template` (which also covers `template_folder.rs` local validation): runs `check_no_extends` on raw `compose.yml` after omitting lines whose trimmed content starts with `[%` and ends with `%]` (standalone template control/comment lines, per `render::validate`'s standalone-tag rule), so `[% if mode == "extends" %]` stays valid while literal `extends:` templates are rejected early during `holo docker templates` listing.
  - **Rendered check (`check_no_extends`)** inside `render::render()` right beside `check_no_include_rendered` and `check_controller`: runs on every rendered `compose.yml` (covering `templates check`, `templates render`, `new`, `configure`, and `holo update`) with no `[% ... %]` exemption, so a placeholder `[[ key ]]:` that renders to `extends:` is always rejected before any file write or Compose call.
- **Error message**: `"compose.yml uses \`extends\`, but a template is one file"`, consistent with the existing `include` error message.

### 2. Defense-in-depth and real-Compose contract test update
- Keep `COMPOSE_EXPERIMENTAL_GIT_REMOTE=false` and `COMPOSE_EXPERIMENTAL_OCI_REMOTE=false` in `crates/holo-templates/src/template_check.rs::no_other_files()` as defense in depth (pinned by existing unit tests in `template_check.rs`).
- Update `crates/holo/tests/docker_real.rs::compose_checks_a_folder_of_templates`: the `extends: { file: https://example.com/app.git, service: app }` case now asserts our pre-Compose refusal (`compose.yml uses \`extends\``) instead of Compose's `remote resource is disabled`, proving `extends` never reaches Compose.

### 3. Secrets, error handling, and complexity
- Error messages never echo template values or host paths.
- Keep `has_extends_scalar`, `in_unquoted_comment`, `valid_extends_before`, and `valid_extends_after` as small pure helpers (`cognitive_complexity < 10`, zero `unsafe`, zero panics outside tests).

## Risks / Trade-offs

- [Harmless false positives on a lone scalar `extends` / `"extends"` / `'extends'`, a comment containing quotes around `"extends"`, or quoted prose placing `extends` directly between YAML punctuation such as `note: "Modes: extends, replaces"`] → Documented in `docs/templates.md` alongside the existing verbatim-tag / `!!binary` notes; unquoted comments (including `# Not supported here: extends`, `# No build, extends, or include is used`, `# - extends`, `restart: always # see: extends`) and word-surrounded prose/commands (`DESCRIPTION: "This extends the timeout"`, `command: ["sh", "-c", "echo extends foo"]`) stay valid.
- [Same-file `extends` is also rejected] → Accepted per user decision; template authors can use standard YAML anchors (`x-common: &common` + `<<: *common`) for intra-file reuse, documented in `docs/templates.md` and `docs/upgrade-notes.md`.
