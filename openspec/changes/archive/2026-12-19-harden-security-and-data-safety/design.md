# Design

## Context

This change addresses the highest-severity correctness, data-safety, and security findings from the v0.26.0 codebase audit across `holo-docker`, `holo-backup`, `holo-config`, `holo-release`, and `holo-update`. See `proposal.md` for scope and `specs/` for observable contracts.

## Goals / Non-Goals

**Goals:**
- Prevent silent container deletion when a service directory is a dangling symlink.
- Close community-template bypasses (`holo.ingress.controller`, top-level `include`, and undisclosed host-file/container access) at both template validation and parsed-Compose boundaries without breaking valid nested keys.
- Prevent unaligned GNU sparse tar creation and crash-inconsistent local backup deletion.
- Enforce strict least-privilege secret export across all subprocesses and complete secret masking/redaction across output, error filters, and HTTP redirects.
- Close boundary validation and symlink-TOCTOU gaps in `holo-config`, `holo-release`, and `holo-update`.

**Non-Goals:**
- Rewriting signal/TUI/network-locking infrastructure (`harden-signals-locking-and-tui`).
- Fixing parser/diagnostics/restore edge cases (`fix-correctness-and-edge-cases`) or restructuring crate boundaries (`refactor-workspace-modularity-and-dry`).

## Decisions

### 1. Dangling service-directory symlinks (`crates/holo-docker/src/stack.rs`)
- Replace `Stack::linked_services() -> Result<Vec<String>>` with a typed helper returning `Vec<DanglingEntry>` where `enum DanglingEntry { Dir(PathBuf), Compose { dir: PathBuf, file: PathBuf } }` (preserving non-UTF-8 `OsStr`/`PathBuf` names).
- Keep a thin `linked_service_names()` wrapper where only UTF-8 directory names are needed (e.g. restore link reporting), while `Stack::deployment_services()` rejects `DanglingEntry::Dir(path)` unconditionally via `holo_config::dangling_link_error(&path, "check it")`, and rejects `DanglingEntry::Compose { dir, file }` unless `dir.join(DISABLED_MARKER).is_file()` (using `is_dangling_link` rather than error-swallowing `Path::is_symlink()`).
- Because `holo docker up` now refuses a dangling service-directory symlink before any DNS step, update `direct-dns/spec.md`'s `"Link to a mount that is down"` scenario to run `holo docker down` so it continues to exercise DNS's own dangling-link guard.
- **Alternative considered:** Relying on `Stack::dangling_link()`. Rejected because `dangling_link()` also fails on optional dangling `compose.local.yml`, which `deployment_services()` intentionally permits.

### 2. Community-template structural guards (`crates/holo-docker/src/{repos,render,template_check}.rs`)
- **Top-level `include` check (allow-list on top-level YAML shape):** Add `check_no_include_raw(text: &str)` (`repos.rs`) and call `check_no_include_rendered(text: &str)` directly inside `render::render()` (`render.rs`, so every render path — `community.rs:185`, `upgrade_repo.rs:70`, `template_folder.rs:68`, and `template_folder.rs:339` — passes through it before writing output or invoking Compose):
  1. Reject a leading UTF-8 BOM (`\u{FEFF}`) and any non-LF line break other than Windows CRLF (`\r\n`): refuse bare `\r`, NEL (`\u{0085}`), LS (`\u{2028}`), and PS (`\u{2029}`).
  2. Enforce a single YAML document: allow at most one leading `---` before any content and an optional trailing `...` followed only by blanks/comments, where a `---` or `...` marker line MUST consist solely of `---` or `...` followed only by spaces/tabs and an optional `#` comment (any other text on the marker line, such as `--- {include: [...]}`, is refused). Refuse any `---` after content and any content after `...`. Require the first non-blank, non-comment line after an optional leading `---` to start at column 0 (refusing an indented top-level mapping).
  3. On rendered YAML (where no `[% ... %]` / `[[ ... ]]` template tags remain), apply an **allow-list** to every column-0 line without exception: allow only blank lines, `#` comments, the standalone leading `---` or trailing `...` marker line defined in rule 2, or a plain (`[A-Za-z0-9_.-]+`) or simply quoted (`'[^']*'` or `"..."` with no `\`) mapping key followed by optional spaces and `:` (followed by space, `#`, or EOL) whose unquoted name is neither `include` nor `<<`. This single allow-list rejects anchors (`&a include:`), tags (`!!str include:`), merge keys (`<<: *a`), aliases (`*`), directives (`%`), explicit keys (`?`), top-level sequences (`-`), flow collections (`{`, `[`), same-line marker flow (`--- {include: [...]}`), multi-document smuggling (`---` / `...` followed by indented `include:`), tab-separated `include` keys (`include\t:`, `include:\t[...]`), and escaped double-quoted keys (`"incl\x75de":`). Note in `docs/templates.md` that sequence items under top-level keys must be indented (zero-indented `- item` at column 0 is rejected).
  4. On raw template text (`repos.rs`, before answers are supplied), apply the same BOM/line-break check and reject column-0 `include:` lines while permitting `[% ... %]` template control lines at column 0; calling `check_no_include_rendered` inside `render::render()` guarantees `new`, `configure`, `templates check`, `templates render`, and `holo update` all enforce the full allow-list on rendered YAML.
  5. Nested keys named `include` (such as `develop.watch[].include` or an environment entry) remain allowed, preserving backwards compatibility with the public template format, while rejecting `compose.yml` inside `render::render()` ensures Compose never processes a top-level `include` directive.
- **Controller label check:** Strengthen the Docker-free `repos::check_controller` (run on raw text in `repos.rs` and rendered text in `render::render()`, covering `check`, `render`, `new`, `configure`, and `holo update` without invoking Docker) with two **stateless** passes (no quote, comment, node-start, or block-vs-flow state machine, eliminating parser-desync bypasses such as `x-a: a,"b`, `it's`, `a#b`, `-\t!!binary`, or `{"K":!!binary &c ...}` / `{"K":&c "..."}`):
  1. **Stateless YAML 1.2 escape decode**: run a single-pass YAML 1.2 escape decoder across the full text — decoding **escaped line breaks** (`\` followed by `\n` or `\r\n`, stripping leading spaces/tabs on the continuation line), hex/Unicode escapes (`\x..`, `\u....`, `\U........`), and single-character escapes (`\\`, `\"`, `\/`, `\0`, `\a`, `\b`, `\t`, `\<TAB>`, `\n`, `\v`, `\f`, `\r`, `\e`, `\ `, `\N`, `\_`, `\L`, `\P`) — and refuse if either the original or decoded text contains `"holo.ingress.controller"`. An escape sequence is decoded only when it is complete and valid (exact required hex digits and valid Unicode scalar value for `\u`/`\U`); otherwise the `\` is emitted literally and scanning resumes at the immediately following character so malformed escapes in comments or single-quoted strings (such as `'\U00000': a, "\x68olo.ingress.controller": direct`) can never swallow a subsequent valid escape.
  2. **Stateless YAML binary/verbatim tag scan**: scan every `!` anywhere in the text:
     - If `!` starts `!<` followed by one or more non-whitespace, non-`>` characters and `>` (a YAML verbatim tag `!<...>`), refuse outright (blocking `!<tag:yaml.org,2002:binary>`, `!<tag:yaml.org,2002:bin%61ry>`, `!<!!binary>`, and `{'K':!<tag:yaml.org,2002:binary> &c ...}`).
     - Otherwise, extract the contiguous run starting at `!` up to the next whitespace (` `, `\t`, `\r`, `\n`) or YAML flow indicator (`,`, `[`, `]`, `{`, `}`), single-pass URI percent-decode `%XX` (case-insensitive hex), and refuse if the decoded token equals `"!!binary"` (blocking `!!binary`, `!!bin%61ry`, `!!%62inary`, `!%21binary`, `!%21bin%61ry`, `-\t!!binary`, `{?\t!!binary}`, `[a=b,\n\t!!binary]`, and `{"K":!!binary &c ...}`, while keeping `!!str`, `!override`, `!reset`, `!reset "50%"`, raw `[% if mode !=x%]`, and plain scalars such as `command: echo done !now 100%` or `!word%` valid; named tag handles already require `%TAG`, which the column-0 allow-list refuses).
  In addition, add `ComposeFile::check_labels(&self) -> Result<()>` in `template_check.rs`, called wherever holo inspects a template with Compose (`community.rs` for `new`/`configure`, and `template_folder.rs` for `templates check`). Inspect `services.*.labels` in the parsed `--no-interpolate` JSON for both map keys and array items (extracting the substring before `=` when present, or treating the entire array item string as the key when no `=` is present, e.g., `"${A:-holo.ingress.controller}"`): reject any key equal to `"holo.ingress.controller"` or containing `$` where `"holo.ingress.controller".starts_with(prefix_before_dollar)` (mirroring `can_be_host`). Note in `docs/templates.md` that any label key containing `$` whose prefix matches `holo.ingress.controller` (including keys starting with `$`) is rejected.
- **Access disclosure:** Extend `template_check::access` to inspect:
  1. Service `secrets` and `configs` referencing top-level `secrets`/`configs` entries with a `file` field (reporting the literal `file` path as a host file mount).
  2. Service `volumes_from` entries.
  3. `network_mode`, `pid`, and `ipc` values starting with `container:` (or `$`-interpolated prefixes that can become `container:`).

### 3. GNU sparse alignment fallback (`crates/holo-backup/src/archive.rs`)
- Extract a pure helper `extents_aligned(extents: &[Extent]) -> bool` checking that every extent followed by a later non-empty extent satisfies `length % 512 == 0`.
- Call `extents_aligned` inside `extents(file: &File, size: u64) -> Result<Option<Vec<Extent>>>`; if false, return `Ok(None)` so `stream_file()` rewinds and falls back to `append_regular()`, which always produces an archive accepted by GNU tar and `tar-0.4.46`.
- Test both the pure `extents_aligned` helper and the regular-fallback round-trip through `verify` and `extract` using synthetic extent lists (since local filesystems typically report block-aligned extents).
- **Alternative considered:** Padding sparse extents to 512-byte boundaries inside `SparseReader`. Rejected because reading beyond the reported data extent on a live-changing file adds complexity and can still diverge on short reads; falling back to `append_regular` is simpler, exact, and keeps cognitive complexity below 10.

### 4. Crash-safe local backup deletion (`crates/holo-backup/src/{manifest,run,inspect}.rs`)
- Add `pub(crate) fn remove_run_dir(path: &Path) -> Result<()>` in `crates/holo-backup/src/manifest.rs`:
  1. Unlink `path.join(MANIFEST_FILE)` (ignoring `ErrorKind::NotFound`).
  2. Call `holo_sys::fs::sync_dir(path)` so the manifest removal is durable before deleting archive payloads.
  3. Call `fs::remove_dir_all(path)`.
- Route both `run::delete_local_runs` and `inspect::rm` through `manifest::remove_run_dir`.

### 5. Secret masking, export scoping, and Compose output redaction (`holo-backup`, `holo-config`, `holo-docker`)
- **`holo-backup/src/inspect.rs`**: Apply `mask(...)` to `manifest.data_dir`, `rule.source`, and `skipped` in `write_run` and `write_details` (matching `write_run_json`).
- **`holo-config/src/lib.rs` & subprocess callers**: Add `Config::preference_exports(&self) -> Vec<(String, String)>` returning only `HOLO_*` host preferences. Keep `Config::exports()` (`HOLO_*` + `env.toml`) strictly for:
  1. External plugins (`crates/holo/src/plugin.rs`), and
  2. `docker compose` commands that interpolate stack configuration (`deploy.rs` Compose invocations and `view.rs`/`resolved_for_backup`).
  Switch every other subprocess caller to `preference_exports()` (or empty extra env):
  - `crates/holo-docker/src/template_check.rs` callers (`community.rs`, `template_folder.rs`, `infra.rs`),
  - `crates/holo-docker/src/ops.rs` (`ps`, `logs`, `restart`, `exec`),
  - `crates/holo-docker/src/cleanup.rs` and `crates/holo-docker/src/overview.rs`,
  - Plain `docker` calls in `crates/holo-docker/src/deploy.rs` (`images::Docker`, `controllers`, `ghcr`, `socket::docker_gid`), giving `Deployment` separate `compose_env()` and `docker_env()` helpers, plus running `id -un` with no extra env vars,
  - `crates/holo-backup/src/proc.rs` and `crates/holo-backup/src/signals.rs` (helper `docker run`, `docker stop`/`start`/`kill`, `docker inspect`).
- **`holo-docker/src/exec.rs`**:
  - Replace `args: Vec<String>` + `secret_args: Vec<usize>` with `enum Arg { Plain(String), Secret(String) }` and `Cmd::arg` / `Cmd::secret_arg`, eliminating manual index tracking in `ghcr.rs` and `images.rs`. Add `"--"` before `reference` in `images.rs:112`.
  - In `value_can_follow(line)`, match `find(line, ENV_ERROR).is_some() || find(line, INTERPOLATION_ERROR).is_some()`.
  - Keep `without_value(line)` cutting at the end of the first line for `INTERPOLATION_ERROR` (matching real Compose's multi-line output pinned in `exec.rs:436-444`), and fail closed in `without_env_value(line)` when `failed to read ` has no subsequent `: `.

### 6. GitHub release & plugin registry boundaries (`holo-release`, `holo-update`)
- **`holo-release/src/github.rs`**:
  - Call `holo_config::check_repository(repo)?` at the entry of `Client::latest`.
  - In `Client::get`, track `let mut on_api = may_send_token(&uri, &self.api);` and update `on_api &= may_send_token(&next, &self.api)` on every redirect hop. Send `Authorization` and `X-GitHub-Api-Version` only when `on_api` is true.
  - Enforce a 30s per-request timeout for JSON/checksum fetches and a bounded total deadline across redirect hops.
- **`holo-update/src/plugin_cli.rs`**: Validate `plugins::is_plugin_name(name)` before constructing `dir.join(name)` or calling `fs::symlink_metadata`, and match `ErrorKind::NotFound` explicitly while returning other I/O errors with path context.
- **`holo-update/src/plugins.rs`**: In `read_record`, open `path` with `rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK, Mode::empty())`, check `file.metadata()?.is_file()`, read with `file.take(RECORD_LIMIT + 1)`, and `ensure!(text.len() as u64 <= RECORD_LIMIT, ...)`.

### 7. Config NUL validation and override synchronization (`holo-config`)
- In `crates/holo-config/src/key.rs::validate`, reject `value.contains('\0')` before key-specific checks for every key.
- In `crates/holo-config/src/lib.rs`, when `set_variables` inserts names into `self.variables`, check whether each stored name has a non-empty environment value (via `set_variables_with_env` / `std::env::var`) and update `self.variable_overrides` accordingly so `variable()` and `exports()` stay consistent in-process.

## Risks / Trade-offs

- [Matching `failed to read ` anywhere in `value_can_follow` can silence remaining output of a command if an unrelated Docker message (e.g., an image pull error) contains that substring] → Accepted security trade-off: preventing multi-line `.env` secret leakage on prefixed Compose errors outweighs losing trailing lines after an error message that already indicates a failure. Update `lines_after_an_env_file_error_are_dropped` (`exec.rs:478`) to match.
- [A community template whose rendered top level uses multi-document `---`/`...`, YAML anchors/tags/merges (`&`, `!`, `<<`), directives (`%`), explicit `?` keys, flow collections, zero-indented sequences (`- item` at column 0), indented top-level mappings, escaped double-quoted top-level keys, UTF-8 BOM, or bare CR/NEL/LS/PS line breaks will now fail] → Single-document allow-list design is required so no YAML spelling can smuggle `include` past pre-Compose validation; normal single-document block-style templates (LF or CRLF), raw `[% ... %]` control lines, and nested `include` keys continue to work. Document the indented-sequence requirement in `docs/templates.md`.
- [Keeping `holo update` and `holo docker templates render` Docker-free (per `updates/spec.md`) means `$`-interpolated list labels such as `- "${A:-holo.ingress}${B:-.controller}=direct"` are only caught by `ComposeFile::check_labels` on `templates check`, `new`, and `configure`, not during `holo update`] → Accepted trade-off to preserve `updates/spec.md`'s no-Docker contract without breaking custom user-authored `holo.ingress.controller` containers in `service-ingress/spec.md`; literal, YAML-escaped (including escaped line breaks), `!!binary` (literal or `%XX`-encoded under any handle), and verbatim `!<...>` controller spellings are all blocked statelessly without Docker during `holo update` and `templates render`.
- [Stateless scanning of `!<[^> \t\r\n]+>` and `%XX`-decoded `!!binary` applies across the whole file, including comments and quoted strings such as `"Hi!<br>"`] → Deliberate simplicity and zero-desync trade-off matching `repos::check_controller`'s existing whole-text check (which already rejects `# holo.ingress.controller` in comments); document in `docs/templates.md` that verbatim `!<...>` tags and `!!binary` tokens are disallowed anywhere in template `compose.yml`.
- [Stacks with a dangling service-directory symlink now fail `up`/`config` instead of silently skipping the entry] → Documented in `docs/upgrade-notes.md`; prevents accidental `--remove-orphans` deletion of live containers when a mount is down.
- [`Config::load_from` accepts an injectable `env` closure for tests] → Add a companion `set_variables_with_env` helper so unit tests remain deterministic without mutating process env.
