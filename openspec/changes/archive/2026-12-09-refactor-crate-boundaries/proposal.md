# Proposal

## Why

Several modules and crate boundaries have grown beyond a single responsibility or accumulated internal duplication and parameter clutter:

- `holo-docker` owns coding-agent guidance (`guidance.rs`, `guidance.md`), forcing `holo-agent` to depend on `holo-docker`, `holo-cloudflare`, and `holo-http`.
- `holo-docker/src/deploy.rs` (1,381 production lines) mixes deployment orchestration with ingress controller discovery and network attach/detach.
- `holo-backup/src/config_archive.rs` (927 production lines) combines backup writing and restore staging/planning in one file.
- `holo-backup/src/run.rs` encodes backup modes (`"snapshot"`, `"stopped"`, `"live"`) as string literals checked in six places, and `holo-backup/src/combined.rs` and `holo-tui/src/backups.rs` separately assemble local and remote run state.
- Several functions across `holo-docker/src/ingress.rs`, `holo-backup/src/walk.rs`, `holo-backup/src/restore.rs`, and `holo-backup/src/config_archive.rs` take 5–7 parameters and adjacent boolean flags, `holo-config/src/key.rs::validate` is 85 lines long with repeated checks, and `holo-docker/src/infra.rs` contains an unused test helper.

There is no GitHub issue for this change. This change builds on `shared-fs-and-signal-safety`.

## What Changes

- Move `guidance.rs` and `guidance.md` from `crates/holo-docker` into `crates/holo-agent` (using `holo-sys` for `Dir` and `git` helpers), and move the `write_stacks` summary formatter to `crates/holo-config` so `holo-agent` no longer depends on `holo-docker`.
- Extract ingress controller discovery, target calculation, and attach/detach logic from `crates/holo-docker/src/deploy.rs` into `crates/holo-docker/src/controllers.rs`.
- Split `crates/holo-backup/src/config_archive.rs` into `config_backup.rs` and `config_restore.rs` (or a `config_archive/` module directory with backup and restore submodules).
- Expose shared local-and-remote run matching helpers from `crates/holo-backup/src/overview.rs` for `combined.rs` and `crates/holo-tui/src/backups.rs` while preserving both views' exact observable behavior (including keeping `<run>.partial` and `<run>` separate in the TUI table).
- Replace stringly-typed backup modes (`"snapshot"`, `"stopped"`, `"live"`) in `crates/holo-backup/src/run.rs` with a typed `BackupMode` enum.
- Group repeated multi-parameter chains and adjacent boolean flags into small context structs and enums (`RouteTarget` in `ingress.rs`, `WalkContext` / `EntryState` in `walk.rs`, `RestoreContext` in `restore.rs`, and `PlanOptions` in `config_archive`).
- Simplify `Key::validate` in `crates/holo-config/src/key.rs` into small category validators and remove the unused `write` test helper in `crates/holo-docker/src/infra.rs`.

No command, option, preference (`holo config` key or `HOLO_*` variable), generated file, or observable behavior is added, changed, or removed. Existing stacks deploy the same way. No migration note is needed.

### Non-goals

- Changing any CLI output, log lines, exit codes, TUI table layout, or backup manifest format.
- Introducing new CLI commands or TUI features (planned in separate changes).
- Changing how `holo-docker` invokes `docker` or `docker compose`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. This is a behavior-preserving internal refactor (`skip_specs: true` in `.openspec.yaml`).

## Impact

- Crates updated: `holo-agent`, `holo-config`, `holo-docker`, `holo-backup`, `holo-tui`, `holo-update`.
- `crates/holo-agent/Cargo.toml` drops its dependency on `holo-docker`; `crates/holo-docker/Cargo.toml` and `crates/holo-update/Cargo.toml` depend on `holo-agent` for `guidance::offer` and `guidance::refresh`.
- Docs: update the crate and module layout in `AGENTS.md`.
