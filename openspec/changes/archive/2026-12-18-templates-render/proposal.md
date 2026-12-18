# Proposal

## Why

Template authors and the CI of `l3uddz/holo-templates` can validate syntax and
Compose structure with `holo docker templates check`, but they have no way to
render a local template checkout into a concrete `compose.yml` for smoke tests
or local inspection. Today, rendering a template requires publishing a GitHub
release and running `holo docker new` against a registered stack. Adding a
non-interactive local render command lets authors and CI test unreleased
templates against the exact same renderer, validator, defaults, and managed
header that `holo docker new` produces.

There is no GitHub issue for this change.

## What Changes

- **New command `holo docker templates render <template-folder>`**: reads one
  local template folder (`compose.yml` and `template.toml`), resolves answers
  without prompting, and writes the rendered managed `compose.yml` to stdout or
  to a file. Help text distinguishes `check <folder>` (a parent folder of
  template folders) from `render <template-folder>` (one template folder).
- **Options on `holo docker templates render`**:
  - `--service <name>`: the service name used for `[[ name ]]` and the header
    (defaults to the template folder name).
  - `--answers <file>`: a flat TOML file of top-level `question = answer`
    entries (strings for `text` and `choice`, booleans for `yes-no`).
  - `--set <question>=<answer>` (repeatable): answers a question on the command
    line, using the same rules as `holo docker new --set`. When combined with
    `--answers`, `--set` overrides the matching key from the file.
  - `--output <file>`: writes the rendered file atomically to `<file>` instead
    of stdout, creating missing parent directories and refusing to overwrite
    the template's `compose.yml`, its `template.toml`, or the `--answers` file.
- **Same validation, defaults, rendering, and managed header**: the command
  reuses the existing local template checks, question validation, `when`
  conditions, `[[ name ]]` default expansion, MiniJinja renderer, 1 MiB size
  limit, and managed repository header (`# holo-template:`, `# Managed by
  holo:`, `# holo-answers:`, and body SHA-256). Because a local checkout has no
  published repository or release tag, the header records
  `repo=holo.local/templates` and `version=0.0.0`. GitHub forbids dots in
  owner names, so no GitHub organization can own `holo.local`, and both
  `Repos::listed` and `Repos::read` refuse `holo.local/templates` without
  suggesting adding it to `template_repos`.
- **Non-interactive, offline, and output-independent of host state**: as for
  every built-in command (`cli` spec), holo loads configuration and `env.toml`
  at startup. `holo docker templates render` itself never prompts, never uses
  stored `holo env` values, host preferences, or registered stacks to resolve
  answers or render output, never modifies `holo env`, config, or any stack,
  sends no network requests, and runs no `docker` command.
- **`holo-templates` smoke fixture boundary**: `holo`'s `--answers` file takes
  a flat TOML table of question keys only. Smoke-runner metadata such as
  `[env]` and `timeout_seconds` stays outside `holo`; the `holo-templates`
  smoke runner extracts the fixture's `[answers]` table into a flat TOML file
  (or passes `--set`) and runs `docker compose` directly on the rendered file
  with service name `smoke-<template>`.
- **Preferences and generated files**: this change adds, changes, and removes
  no `holo config` preferences (`HOLO_*` variables) and no generated stack
  files (`.compose.auto*.yml`). When `--output` is given, holo writes only that
  file.

Existing stacks deploy the same way after this change. Files from built-in and
repository templates stay unchanged. No migration note in
`docs/upgrade-notes.md` is needed.

### Non-goals

- Running `docker compose config` or starting containers during `render`.
  `holo docker templates check` already validates Compose structure across
  answer combinations, smoke tests run `docker compose` directly on the
  rendered file, and keeping `render` free of Docker lets authors inspect
  broken rendered output and run `render` without Docker installed.
- Parsing smoke-runner fixture schemas (`[answers]`, `[env]`,
  `timeout_seconds`) inside `holo`.
- Rendering a built-in template (`dockflare`, `caddy`, `autoheal`) or fetching
  a remote template from GitHub.
- Interactive prompts or storing `variable` answers in `holo env`.
- Installing a rendered template directly into a registered stack or checking
  stack name collisions (that stays the job of `holo docker new`).
- Custom `--repo` or `--version` overrides for the managed header, or a new
  header format outside the existing `repo=<owner>/<repo> ... version=<semver>`
  grammar.

## Capabilities

### New Capabilities

<!-- None. This extends existing capabilities. -->

### Modified Capabilities

- `community-templates`: add `holo docker templates render <template-folder>`
  with `--service`, `--answers`, `--set`, and `--output`, including flat TOML
  answer validation, override precedence, `holo.local/templates` sentinel
  handling, output self-overwrite protection, and non-interactive offline
  behaviour.
- `updates`: exempt `holo.local/templates` from the warning hint to add an
  unlisted repository to `template_repos`, skip it even if listed, and report
  `repository not listed` in `holo update --check`.
- `terminal-ui`: run `holo docker templates render` in the output pane.

## Impact

- `crates/holo-docker`:
  - `lib.rs`: add `Render` under `TemplatesCommand` and clarify `Check` vs
    `Render` help text.
  - `repos.rs`: export the `holo.local/templates` sentinel constant and refuse
    it in both `Repos::listed` and `Repos::read` without suggesting
    `holo config set template_repos`.
  - `template_folder.rs`: share local template reading with `check` without
    changing `check`'s handling of non-template links, and add `render` using
    `managed::from_repository` and `files::write_durable` with device/inode
    self-overwrite checks and trailing-slash-safe symlink checks.
  - `questions.rs`: split `Questions::ask` so one shared answer-resolution loop
    handles both `ask` and `render`, add flat TOML answer parsing with safe
    line-only parse errors, and use neutral `when`-condition error wording.
- `crates/holo-tui`:
  - `action.rs`: add `"docker templates render"` to `PANE_COMMANDS` and its
    routing test so `palette_covers_the_cli` stays green.
- Tests: unit tests in `crates/holo-docker` (`questions.rs`, `repos.rs`,
  `template_folder.rs`) and `crates/holo-tui` (`action.rs`), plus end-to-end
  tests in `crates/holo/tests/templates.rs`.
- Docs: update `docs/templates.md`, `docs/deploy.md`, `docs/updating.md`,
  `crates/holo-agent/topics/update.md`, and `AGENTS.md`.
- Dependencies and workspace constraints: no new crates and no new
  dependencies; stays within the Rust 2024 workspace rules (static `x86_64`
  musl build, `#![forbid(unsafe_code)]`, no panics in production code,
  cognitive complexity below 10).
