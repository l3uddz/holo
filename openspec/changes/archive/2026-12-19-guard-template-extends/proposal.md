# Proposal

## Why

Community templates must be self-contained single files and must never act as ingress controllers. Today, `holo docker templates render` and `holo update` run without Docker, so a template using `extends` (for example `extends: { file: ../../infra/caddy/compose.yml, service: caddy }`) passes rendering and gets written to disk. Even on Compose-checked commands (`templates check`, `new`, `configure`), an absolute `extends.file` path can read another Compose file on the host and pull in hidden services, mounts, or `holo.ingress.controller` labels at deploy time.

## What Changes

- **Refuse `extends` in community templates across all template commands**:
  - Reject any community template whose raw or rendered `compose.yml` uses `extends` as a YAML mapping key or standalone YAML scalar (covering plain, single-quoted, double-quoted, YAML 1.2 escape-decoded, explicit `?` key, multiline, flow-collection, and anchor/alias-as-key spellings, without adding a third-party YAML dependency).
  - Run the check in raw template validation (skipping standalone `[% ... %]` template control lines) and inside `render::render()` on every rendered output, so `holo docker templates`, `templates check`, `templates render`, `new`, `configure`, and `holo update` all fail closed before writing a file or invoking Compose (listing checks raw templates; the other five commands also check rendered output).
  - Keep unquoted comments (with no quotes on that line) and ordinary prose/command strings where `extends` is surrounded by words (such as `# This image extends alpine`, `# Not supported here: extends`, `restart: always # see: extends`, or `DESCRIPTION: "This extends the timeout"`) valid.
- **Keep Compose remote-resource hardening as defense in depth**: Retain `COMPOSE_EXPERIMENTAL_GIT_REMOTE=false` and `COMPOSE_EXPERIMENTAL_OCI_REMOTE=false` when invoking `docker compose config`.
- **Update specs, tests, and docs**: Update `openspec/specs/community-templates/spec.md`, `crates/holo/tests/docker_real.rs`, `crates/holo/tests/templates.rs`, and `docs/templates.md` to reflect that `extends` is disallowed in community templates.

### Scope and non-goals

- **GitHub issue**: None (follow-up from the codebase review findings).
- **Non-goals**:
  - Adding a third-party YAML parser crate to the workspace.
  - Blocking `extends` in hand-written (non-template) stack Compose files or `compose.local.yml`.
  - Detecting labels baked into container images or external `label_file` paths (pre-existing Compose/Docker limitations outside single-file template validation).
- **Commands, options, preferences, and generated files**:
  - Commands/options: no new commands or flags; `holo docker templates`, `templates check`, `templates render`, `new`, `configure`, and `holo update` now reject community templates that use `extends`.
  - Preferences (`holo config` / `HOLO_*`): none added, changed, or removed.
  - Generated files: none changed.
- **Compatibility and migration**:
  - Existing deployed stacks and published community templates that do not use `extends` keep working unchanged.
  - A community template using `extends` (including same-file `extends`) is now rejected; authors can use standard YAML anchors (`x-common: &common` and `<<: *common`) for intra-file reuse instead. Document this in `docs/templates.md` (and note it in `docs/upgrade-notes.md` as a template-authoring rule tightening).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `community-templates`: Add `Templates cannot use extends` to forbid `extends` (including plain, quoted, escape-decoded, explicit-key, flow, and anchor/alias spellings) across raw and rendered community templates without invoking Compose while keeping unquoted comments and word-surrounded prose valid, and update `A template is one file` (`File from a URL` scenario) for pre-Compose refusal of `extends`.

## Impact

- `crates/holo-templates`: `repos.rs`, `render.rs`.
- `crates/holo/tests/`: `templates.rs`, `docker_real.rs`.
- `docs/`: `templates.md`, `upgrade-notes.md`.
