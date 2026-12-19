# Proposal

## Why

A full codebase audit uncovered high-severity correctness, data-safety, and security defects across deployment, community templates, backups, secret handling, config validation, and release/plugin updates. Dangling service-directory symlinks can cause `holo docker up --remove-orphans` to destroy live containers; community-template guards against `holo.ingress.controller` and `include:` are bypassable; unaligned GNU sparse extents can write unrestorable backup archives; partial local backup deletion can leave a corrupt run looking healthy; and several paths expose or mishandle `holo env` secrets or API credentials.

There is no GitHub issue for this change.

## What Changes

- **Reject dangling service-directory symlinks before deployment (`holo-docker`)**: `holo docker up` and `holo docker config` refuse a broken symlink at `<stack>/<service>` itself (not only `<stack>/<service>/compose.yml`) before running Compose or publishing generated files, and preserve non-UTF-8 entry visibility during link scanning.
- **Close community-template security bypasses (`holo-docker`)**:
  - Run stateless YAML 1.2 escape decoding (including escaped LF/CRLF line breaks) and stateless YAML tag scanning (rejecting every `!<...>` verbatim tag and any `!`-token whose URI percent-decoded form equals `!!binary`) in the Docker-free `holo.ingress.controller` check (covering `check`, `render`, `new`, `configure`, and `holo update` without invoking Docker), and check parsed Compose JSON `services.*.labels` (including `$`-interpolated list labels) on Compose-checked commands (`templates check`, `new`, `configure`).
  - Enforce a single-document column-0 top-level YAML allow-list on rendered template `compose.yml` (refusing UTF-8 BOM, bare CR/NEL/LS/PS line breaks, multi-document `---`/`...` markers, top-level anchors/tags/merges/aliases/directives/`?`/`-`/flow/indented/escaped keys, and raw or rendered top-level `include`) before invoking `docker compose config`, while keeping CRLF, raw template control tags, and nested `include` keys valid.
  - Extend the template access summary to report top-level `secrets` and `configs` `file:` mounts, `volumes_from`, and `container:` namespace sharing in `network_mode`, `pid`, and `ipc`.
- **Prevent unrestorable GNU sparse archives (`holo-backup`)**: verify 512-byte alignment on every non-final non-empty sparse extent before writing a GNU sparse tar entry, falling back to regular streaming when unaligned.
- **Make local backup deletion crash-safe (`holo-backup`)**: remove `manifest.toml` and sync the run folder before calling `remove_dir_all` in both retention cleanup and `holo backup rm`, so an interrupted deletion cannot leave a half-deleted run looking healthy.
- **Close secret exposure and redaction gaps (`holo-backup`, `holo-docker`, `holo-config`)**:
  - Mask stored `holo env` values in `data_dir`, exclusion sources, and skipped paths in plain-text `holo backup show` (matching `--json`).
  - Pass stored `holo env` variables only to `docker compose` commands that interpolate stack configuration and to external plugins; export only `HOLO_*` preferences to every other subprocess (plain `docker` calls in `deploy`, `ops`, `cleanup`, `overview`, and `holo-backup`, non-interpolating template checks, and host probes like `id`).
  - Harden Compose output redaction so prefixed `failed to read ` errors also drop subsequent lines, `without_env_value` fails closed without `: `, and command secret arguments use a typed enum instead of fragile positional indices (with `--` before image references in `docker image inspect`).
- **Harden GitHub release and plugin registry boundaries (`holo-release`, `holo-update`)**:
  - Validate `owner/name` repository format inside `holo-release`'s `Client::latest`.
  - Track API origin monotonically across redirect hops so an off-origin asset redirect can never bounce back and re-attach `Authorization` or `X-GitHub-Api-Version`, and enforce tighter per-request/overall redirect timeouts.
  - Validate plugin names before calling `lstat` in `holo plugin rm` and propagate non-`NotFound` I/O errors instead of reporting "not installed"; open `release.toml` with `O_NOFOLLOW | O_CLOEXEC` and bounded reads (`.take(RECORD_LIMIT + 1)`).
- **Close `holo-config` validation and override invariants (`holo-config`)**:
  - Reject NUL (`\0`) characters in preference values so exported `HOLO_*` variables can never break child process spawning.
  - Keep `Config`'s environment override tracking synchronized when variables are stored in-process via `set_variables`.

No new commands, options, preferences (`holo config` keys or `HOLO_*` variables), or generated files are added or removed. Existing valid stacks deploy the same way.

**Backwards compatibility & migration notes (`docs/upgrade-notes.md`)**:
- Stacks containing a dangling symlink at `<stack>/<service>` deployed previously (silently omitting that service); after this change, `holo docker up` and `holo docker config` refuse the stack and exit 1 until the link is fixed or removed. Add a note to `docs/upgrade-notes.md`.
- Community templates that smuggle top-level `include` via quoting, escaping, flow maps, markers, or rendering are now rejected across all template commands; `holo.ingress.controller` smuggling via YAML escapes (including escaped line breaks), `!!binary` (literal or `%XX`-encoded under any handle such as `!%21binary`), or `!<...>` verbatim tags is rejected across all template commands (including Docker-free `holo update` and `templates render`), and `$`-interpolated controller labels are rejected on Compose-checked commands (`templates check`, `new`, `configure`). Valid nested `include` keys (such as `develop.watch[].include`) remain allowed.

### Non-goals

- Signal-handling, TUI terminal safety, and cross-stack network locking (planned in `harden-signals-locking-and-tui`).
- YAML editor parser bugs, backup restore staging cleanup, `rclone` env hardening, DNS/deploy edge cases, and host diagnostics fixes (planned in `fix-correctness-and-edge-cases`).
- Crate splitting, monolith decomposition, and cross-crate DRY refactoring (planned in `refactor-workspace-modularity-and-dry`).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: refuse dangling service-directory symlinks before deployment, and drop subsequent lines after prefixed `failed to read ` Compose errors.
- `direct-dns`: update the dangling-mount scenario to run `holo docker down`, since `holo docker up` now fails before DNS on a dangling service link.
- `community-templates`: enforce top-level `include` and `holo.ingress.controller` bans structurally on raw/rendered templates and parsed Compose JSON, and disclose `secrets`/`configs` `file:`, `volumes_from`, and `container:` namespace access.
- `backup`: fall back to regular entries on unaligned non-final sparse extents, remove `manifest.toml` before deleting local run folders, and mask stored `holo env` values in `data_dir`, exclusion sources, and skipped paths in plain-text `holo backup show`.
- `stack-env`: limit `env.toml` secret exports strictly to interpolating `docker compose` commands and external plugins (giving every other subprocess only `HOLO_*` preferences), and keep in-process environment overrides authoritative after storing variables.
- `host-preferences`: reject NUL characters in preference values.
- `updates`: ensure an off-origin redirect never re-attaches the GitHub token or API-version header on a later redirect back to the API origin, and validate repository format at the release client boundary.
- `plugin-registry`: validate plugin names before inspecting the filesystem, report non-`NotFound` removal errors instead of masking them as absent, and reject symlinked or oversized `release.toml` files without TOCTOU truncation.

## Impact

- Crates updated: `holo-config`, `holo-docker`, `holo-backup`, `holo-release`, `holo-update`.
- Tests: unit tests in each crate plus end-to-end tests in `crates/holo/tests/cli.rs`, `templates.rs`, `backup.rs`, `update.rs`, `dns.rs`, and `images.rs`.
- Docs: update `docs/upgrade-notes.md`, `docs/configuration.md`, `docs/templates.md`, `docs/backup.md`, `docs/deploy.md`, `docs/plugins.md`, and `docs/updating.md`.
