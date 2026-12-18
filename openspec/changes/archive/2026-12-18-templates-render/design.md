# Design

## Context

See `proposal.md` for motivation and scope, and the delta specs under
`specs/community-templates/spec.md`, `specs/updates/spec.md`, and
`specs/terminal-ui/spec.md` for the observable requirements.

`crates/holo-docker` already implements every piece of the community template
pipeline across small focused modules:

- `template_folder.rs`: `holo docker templates check <folder>`, which reads
  local template directories (`compose.yml` and `template.toml`) with the same
  256 KiB regular-file checks used for release archives.
- `repos.rs`: `read_template` (name rules, reserved built-in names, non-empty
  UTF-8 `compose.yml`, no `# holo-template:`, no `holo.ingress.controller`, no
  `include:`, `Metadata::parse`, `render::validate`), `RepoTemplate`, and
  `Repos::listed`.
- `questions.rs`: `Metadata`, `Questions`, `Answer`, `Answers`, `--set`
  parsing (`parse_set`), `when` conditions, `[[ name ]]` default expansion
  (`default_for`), and answer validation (`validate_answer`).
- `render.rs`: MiniJinja rendering with `[[ ]]` / `[% %]`, strict undefined
  behaviour, lowercase booleans, 1M fuel limit, 1 MiB bounded writer, and
  post-render `check_controller` on the rendered Compose body.
- `managed.rs`: `from_repository`, which renders the Compose body through
  `render::render`, prepends `# Managed by holo:` and `# holo-answers:`,
  computes the body SHA-256, formats `# holo-template:`, and enforces the
  1 MiB `holo_sys::dir::FILE_LIMIT`.
- `scaffold.rs`: `check_name(name, None)` for service names.
- `files.rs`: `write_durable`, backed by `holo_sys::fs::replace` (unique
  `O_CREAT | O_EXCL` sibling temp file, parent creation, fsync, atomic rename,
  replacing a destination symlink without modifying its target).

`crates/holo/src/main.rs` calls `Config::load()` before dispatching every
built-in command except `__helper` (as required by `openspec/specs/cli/spec.md`).
`crates/holo-tui/src/action.rs` classifies every built-in CLI subcommand in
`PANE_COMMANDS` or `TERMINAL_COMMANDS`, enforced by `palette_covers_the_cli` in
`crates/holo/src/main.rs`.

The workspace uses Rust 2024, builds statically for `x86_64-unknown-linux-musl`,
forbids `unsafe`, disallows `unwrap`/`expect`/`panic` in non-test code, and
enforces clippy pedantic plus cognitive complexity below 10 per function.

## Goals / Non-Goals

**Goals:**

- Reuse the existing local reader, question validator, default resolver,
  MiniJinja renderer, and managed header writer in `crates/holo-docker` with
  zero duplicated template logic.
- Add no new crate and no new Cargo dependency (and leave `holo-release` and
  `holo-sys` unchanged).
- Keep `holo docker templates render` completely offline, non-interactive,
  output-independent of host `holo env`/preferences/stacks, and free of any
  `docker` subprocess.
- Keep potential secrets out of error messages and logs, and prevent `--output`
  from clobbering input files.

**Non-Goals:**

See `proposal.md` — Non-goals.

## Decisions

### 1. Crate and module ownership

No new crate is needed, and `holo-release` and `holo-sys` stay untouched:

- **`crates/holo-docker/src/lib.rs`**: add `Render` under `TemplatesCommand`
  with positional `folder: PathBuf` (`value_name = "TEMPLATE_FOLDER"`) and long
  options `--service`, `--answers`, `--set` (`Vec<String>`,
  `allow_hyphen_values = true`), and `--output`. Clarify clap help text so
  `check` clearly takes a parent folder of templates while `render` takes one
  template folder. Keep `acts_on_stack_files` returning `false` for
  `DockerCommand::Templates`. Dispatch to `template_folder::render`.
- **`crates/holo-docker/src/repos.rs`**: define
  `pub(crate) const LOCAL_REPO: &str = "holo.local/templates";` and a shared
  helper `reject_local_repo(repo: &str) -> Result<()>` that rejects it
  (case-insensitively) with an error stating that `holo.local/templates` is a
  local template render rather than a GitHub repository and omitting the
  `holo config set template_repos` hint. Call `reject_local_repo` at the top of
  both `Repos::listed` (before searching `template_repos`) and `Repos::read`
  (before calling `self.client.latest`), covering qualified lookups,
  `configure`, `update`, bare-name lookups (`Repos::find(None, ...)`), and
  `holo docker templates` listing.
- **`crates/holo-docker/src/template_folder.rs`**: owns both `templates check`
  and `templates render`. Share `read_file` and `repos::read_template` between
  them while keeping `check_folder`'s early `None` return unchanged when a
  symlinked directory holds neither `compose.yml` nor `template.toml`. Add
  `render` and small focused helpers for path normalization, template name
  derivation, bounded answers reading, device/inode overwrite checks, and
  output writing, keeping each function below cognitive complexity 10.
- **`crates/holo-docker/src/questions.rs`**: split `Questions::ask` so `ask`
  parses `cli` via `parse_set` and delegates to a single internal resolution
  loop taking a pre-parsed `BTreeMap<&str, Answer>` (plus whether `variable`
  questions are handled or skipped). Add `Questions::parse_toml` and a thin
  `Questions::resolve_answers` entry point that parses `--answers` + `--set`,
  merges them, and invokes that exact same loop. Update the `when`-condition
  error to neutral wording (`` `{name}` cannot be answered because its condition
  is false ``) and the `YesNo` boolean hint to `(use a boolean in TOML)`.
- **`crates/holo-tui/src/action.rs`**: add `"docker templates render"` to
  `PANE_COMMANDS` and cover it in `routes_commands_and_confirms_only_when_required`.
  Every option has a long name and `--set` uses `ArgAction::Append`, so the TUI
  form handles it without adding entries to `EXCLUDED` in `palette.rs`.

Alternative: a separate `template_render.rs` module. `template_folder.rs` is
currently 180 lines and already owns local template folders and `read_file`.
Keeping `check` and `render` together lets them share `read_file` privately
without widening visibility across `holo-docker`.

### 2. Local template directory path, trailing-slash symlink safety, and name derivation

`holo docker templates render <template-folder>` points directly at one
template folder (such as `./plex`), unlike `check <folder>`, which scans a
parent folder of many templates.

On POSIX systems, `fs::symlink_metadata("./linked/")` follows the symlink
because of the trailing `/`. To prevent trailing-slash bypasses:

1. Rebuild `<template-folder>` from `Path::components()` into a normalized
   `PathBuf`, which strips trailing slashes while preserving `.`, `..`, and `/`.
2. Call `fs::symlink_metadata` on that normalized path. Refuse symbolic links
   with the same message as `templates check`, and refuse non-directories.
3. Take `normalized.file_name()`. If it is `None` (for `.` or `..`), resolve
   the directory path with `fs::canonicalize` and take its `file_name()`.
4. Validate the derived name and regular files `compose.yml` and `template.toml`
   through `read_file` and `repos::read_template` (1 to 32 lowercase letters,
   digits, and `-`, not starting with `-`, not a built-in name, files <= 256
   KiB, no `include:`, no `holo.ingress.controller`, valid `template.toml`,
   valid MiniJinja syntax). Also retain each opened file's `(dev, ino)` for
   the `--output` overwrite check.
5. Choose `service`: `--service` if given, otherwise the template name.
   Validate `service` with `scaffold::check_name(service, None)`.

Alternative: `<repo-folder> <template>` as two positional arguments. Passing
`<template-folder>` directly works for both a full repository checkout
(`./plex`) and a standalone template directory in a temporary folder or test
fixture.

### 3. Single managed file builder with `repo=holo.local/templates` and `version=0.0.0`

`template_folder::render` constructs a `RepoTemplate` with:

- `repo`: `repos::LOCAL_REPO.to_owned()` (`"holo.local/templates"`)
- `name`: the validated template folder name
- `version`: `Version::parse("0.0.0").context("invalid local template version")?`
  (requiring no changes to `holo-release` and zero `unwrap`)
- `metadata` and `compose`: from the validated local template

It then calls `managed::from_repository(&template, service, &answers)`.

Why `holo.local/templates` instead of `local/templates`:

- GitHub forbids `.` in user and organization names, so no GitHub account can
  ever own `holo.local` (unlike `Local`, which is a valid GitHub org name).
- `holo_config::check_repository` and `managed::Header::parse` both permit `.`
  in `owner` and `name`, so line 1 stays 100% compatible with existing managed
  headers and `managed::inspect`.
- Checking `repo.eq_ignore_ascii_case(LOCAL_REPO)` in both `Repos::listed` and
  `Repos::read` guarantees `holo docker new --template holo.local/templates/...`,
  `holo docker configure`, `holo update`, `holo update --check` (which reports
  `repository not listed`), bare-name `holo docker new --template <name>`, and
  `holo docker templates` all refuse or skip it cleanly without suggesting
  `holo config set template_repos` and without contacting GitHub — even if a
  user manually adds `holo.local/templates` to `template_repos`. On an older
  `holo` binary without this guard, `holo update` still skips it by default
  because `holo.local/templates` is not in the default `template_repos`, and
  GitHub cannot issue that owner even if added.

Why reuse `managed::from_repository`:

- Zero duplication of `repository_comments`, `render::render`, header
  formatting, SHA-256 hashing, post-render `check_controller` (on the Compose
  body), or the 1 MiB limit.
- The body (lines 2 onward) and its SHA-256 are byte-for-byte identical to
  `holo docker new` with the same answers and service name.

Alternative: introduce a new `Origin::Local` header variant or omit the header.
Omitting the header would not match `holo docker new`, breaking tests that
verify managed file parsing and `# holo-answers:`. Adding a new header variant
would break compatibility with older `holo` versions and duplicate header logic.

### 4. Flat TOML answers format, smoke-fixture boundary, and single answer loop

`--answers <file>` accepts a **flat** top-level TOML table of
`<question> = <answer>` pairs only (matching `template.toml`'s `when` table and
`# holo-answers:` JSON keys).

Smoke-fixture integration boundary:

- `holo-templates` smoke fixtures hold additional runner metadata alongside
  answers (`[answers]`, `[env]`, `timeout_seconds`). Keeping `[env]` and
  timeouts outside `holo` avoids coupling the core CLI to a single repository's
  CI harness schema.
- The `holo-templates` smoke runner extracts the `[answers]` table into a flat
  TOML file (or passes `--set` flags), runs
  `holo docker templates render <template-folder> --service smoke-<template> --answers <flat-file> --output <path>`,
  and then invokes `docker compose` directly on the rendered file.

In `template_folder.rs`, `--answers <file>` is opened with `File::open` (recording
its `(dev, ino)` from `file.metadata()` for the self-overwrite check) and read
through a bounded reader (`Read::take(TEMPLATE_FILE_LIMIT + 1)`) so both
regular files and process substitutions work while capping memory at 256 KiB.

In `questions.rs`:

1. `Questions::parse_toml(&self, text: &str) -> Result<BTreeMap<&str, Answer>>`:
   - Parses `text` with `toml::from_str::<toml::Table>(text)`.
   - On parse failure, **never** formats `err.message()` or `err.to_string()`
     (in pinned `toml` 1.2.3, `err.message()` can embed offending literals such
     as overflowing integers). Instead, computes the 1-based line number from
     `err.span()` and returns a fixed message: `"invalid TOML at line {line}"`
     (or `"invalid TOML"` when `span()` is `None`).
   - For each `(key, value)` in the table:
     - Looks up `question` by `key` in `self.0`. If missing, fails with
       `self.answers_help()` listing the template's questions without echoing
       `key` or `value`.
     - Rejects `Kind::Variable` with `set \`{name}\` with \`holo env set {name}\``.
     - Maps `toml::Value::String` to `Answer::Text` and `toml::Value::Boolean`
       to `Answer::Bool`; rejects any other TOML type (integer, float, array,
       table such as `[answers]`, datetime) with an error naming `{name}` and
       that answers must be strings or booleans, without echoing the value.
     - Validates via `question.validate_answer(&answer)` with context
       `invalid answer for \`{name}\``.
2. `Questions::parse_set(&self, cli: &[String])` runs unchanged, keeping its
   duplicate-flag check and value-redacting errors.
3. Merging: start with the map from `--answers` (empty if omitted) and extend
   it with the map from `--set`, so `--set` overrides the matching key from
   `--answers`. Both sources are validated before merging so an invalid value
   in `--answers` is never silently hidden by `--set`.
4. Single shared resolution loop: split `Questions::ask` so `ask` calls
   `parse_set` and delegates to a private `resolve_provided` helper that walks
   `self.0` in question order. `Questions::resolve_answers` calls the exact same
   helper with `terminal: false` and a `Variables::Skip` mode (so `variable`
   questions are skipped without inspecting `holo env` or logging `holo env
   set`). The `when`-excluded error uses neutral wording:
   `` `{name}` cannot be answered because its condition is false ``.

### 5. Host config startup vs render independence

`crates/holo/src/main.rs` loads `Config` (including `env.toml`) before running
any built-in command except `__helper`, as required by
`openspec/specs/cli/spec.md`. `holo docker templates render` keeps that
contract unchanged (an invalid `config.toml` or `env.toml` still stops the
command), while `render` itself takes no `&Config` or stack state: it never
reads stored `holo env` values, preferences, or registered stacks to resolve
answers or render output, and never modifies any host file other than the
requested `--output` file and its missing parent directories.

### 6. No Docker Compose execution in `render`

`holo docker templates render` does not call `docker compose config`.

Rationale:

- `holo docker templates check` already runs `docker compose config
  --no-interpolate` and `check_names` across every answer combination.
- In `holo-templates` CI smoke tests, the smoke runner invokes `docker compose`
  directly on the rendered file with service name `smoke-<template>`.
- Skipping `docker` lets authors render and inspect broken YAML to debug line
  numbers reported by `templates check` (keeping in mind that the managed file
  prepends 3 header/comment lines before the Compose body, so Compose line
  numbers on rendered output are 3 higher than in `templates check`), and lets
  `render` run in environments without Docker installed.

Alternative: run `ComposeFile::read` and `check_names` inside `render` (with a
`--no-check` escape hatch). That would require Docker for a pure text render
and duplicate validation that `templates check` and downstream `docker compose`
already perform.

### 7. Output writing, self-overwrite guard, and failure atomicity

- When `--output <file>` is omitted: write the rendered string to a locked
  `io::stdout()` and flush. Nothing is written until validation and rendering
  succeed completely.
- When `--output <file>` is given:
  1. Before creating any directory or writing, run the self-overwrite guard:
     - If `<file>` contains any `Component::ParentDir` (`..`) and its parent
       directory (`holo_sys::fs::parent_dir(path)`) does not exist yet, fail
       immediately with exit code 1 before creating anything (preventing
       `--output missing/../compose.yml` from resolving back onto an input file
       after `create_dir_all`).
     - Inspect `<file>` with `fs::metadata` (following symbolic links so a
       symlinked `--answers` file such as `smoke.toml -> real.toml` matches the
       opened file's identity). If `<file>` resolves to an existing file,
       compare `(meta.dev(), meta.ino())` against the `(dev, ino)` of the
       opened template `compose.yml`, `template.toml`, and `--answers` file (if
       provided). If any match (including via relative paths like `.` +
       `compose.yml`, symlinked parent directories, symlinks to an input file,
       or hard links), fail with exit code 1 and refuse to overwrite the input
       file. A symbolic link to an unrelated file does not match and is still
       atomically replaced without modifying its target.
  2. Write through `files::write_durable(path, &contents)`, which creates
     missing parent directories, writes to a unique sibling temporary file with
     `O_CREAT | O_EXCL`, syncs file and directory, and atomically renames into
     place — replacing a symbolic link at `<file>` with a regular file without
     modifying the link's target.
  3. Log `done!("rendered {} to {}", template.name, path.display())` on stderr.
  4. On any error before step 2, neither `<file>` nor missing parent
     directories are created or modified.

### 8. Secret handling

Ordinary non-secret `text`, `choice`, and `yes-no` answers are intentionally
written into the rendered `compose.yml` and its `# holo-answers:` line, just as
in `holo docker new`. Secrets belong in `variable` questions (stored via
`holo env`), not in template answers.

If a user or script mistakenly puts a secret or variable in `--answers <file>`
or `--set`, it stays out of error messages and logs (including `-vv`) by:

- Rejecting `Kind::Variable` in both `--answers` and `--set` before inspecting
  the value, naming only the variable name and `holo env set <name>`.
- Never formatting `toml::de::Error::message()` or `to_string()` on malformed
  TOML; emitting only fixed text and the line number from `error.span()`.
- Never repeating any answer value, any unknown key from `--answers`, or any
  rejected `--set` argument in errors or debug/trace logs.
- Never reading stored `holo env` values during `render` and never writing
  `variable` values into `# holo-answers:` or rendered output.

### 9. Keeping functions simple and musl-safe

- Split `template_folder::render` into small focused helpers
  (`normalize_dir`, `template_name`, `read_local_template`, `read_answers_file`,
  `check_output_not_input`, `write_output`) and keep `questions.rs` helpers
  (`parse_toml`, `parse_toml_answer`, `toml_error_line`, `resolve_provided`)
  compact, with every production function below cognitive complexity 10.
- Return `anyhow::Result` with `.context(...)` / `.with_context(...)`
  everywhere; zero `unwrap`, `expect`, or `panic` in non-test code.
- Use only existing workspace crates — zero `unsafe` and fully compatible with
  static `x86_64-unknown-linux-musl` builds.

## Risks / Trade-offs

- [Rendered file is not checked with Compose during `render`] → Authors and CI
  run `holo docker templates check` to validate all branches with Compose, and
  smoke tests run `docker compose` directly on the rendered file. Note that
  Compose line numbers on a rendered file are 3 lines higher than in
  `templates check` due to the 3 managed header lines.
- [A user copies a locally rendered file into a real stack and runs `holo
  update` or `holo docker configure`, or adds `holo.local/templates` to
  `template_repos`] → Both `Repos::listed` and `Repos::read` always reject
  `holo.local/templates` without suggesting `template_repos` and without
  contacting GitHub, so `holo update` warns and leaves the file untouched
  (`--check` shows `repository not listed`), `configure` refuses cleanly, and
  `templates` / bare-name lookup send no request for it.
- [A template folder with a 1-character name such as `a` is valid as a template
  name but too short for a default service name] → `scaffold::check_name`
  rejects it with a clear error explaining the 2-to-55-character rule, and the
  user can pass `--service <name>`.
- [An answers TOML file uses a string `"true"` for a `yes-no` question or a
  nested `[answers]` table] → `parse_toml` / `validate_answer` rejects it with
  a clear error saying to use a flat TOML table with strings and booleans,
  staying consistent with `template.toml`.

## Migration Plan

Nothing to migrate. Existing stacks, templates, managed headers, and config
files do not change. Rollback is removing the subcommand and the `LOCAL_REPO`
checks in `Repos::listed` and `Repos::read`.
