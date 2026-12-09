# Design

## Context

See `proposal.md` for motivation and scope. Once `shared-fs-and-signal-safety` moves `Dir`, `Entry`, `Version`, and safe file helpers into `crates/holo-sys`, `guidance.rs` no longer needs `holo-docker`'s internal `files.rs`. This enables cleaning up crate boundaries and splitting the largest multi-responsibility modules without changing any observable behavior.

## Goals / Non-Goals

**Goals:**

- Make `holo-agent` own all coding-agent instructions and guidance files (`topics/`, `guidance.rs`, `guidance.md`) with zero dependency on `holo-docker` or `holo-cloudflare`.
- Break up `crates/holo-docker/src/deploy.rs` and `crates/holo-backup/src/config_archive.rs` along existing responsibility seams so each module has one job.
- Eliminate stringly-typed backup modes and 5–7 parameter / multi-boolean signatures across `holo-backup` and `holo-docker`.
- Keep every production function at cognitive complexity below 10, return `anyhow::Result` with context, and keep secrets out of logs, errors, and command output.

**Non-Goals:**

- Adding new crates (only `holo-sys` from `shared-fs-and-signal-safety` is added).
- Changing any observable CLI output, TUI row rule, exit code, or manifest schema.

## Decisions

### 1. Move `guidance.rs` and `guidance.md` to `crates/holo-agent`

- `crates/holo-agent/src/guidance.rs` (with `crates/holo-agent/src/guidance.md`) owns `VERSION`, `text()`, `init()`, `offer()`, and `refresh()`, importing `holo_sys::dir::{Dir, Entry, Version, FILE_LIMIT}` and `holo_config::Config`.
- `guidance::offer` also needs the `git` top-level check and interactive `ask` prompt currently in `holo-docker/src/git.rs`. Keep the tiny `git_top(root)` and `ask(question)` helpers either inside `guidance.rs` (only ~15 lines each, with no Compose knowledge) or in `holo-sys` if shared with `holo-docker/src/git.rs`.
- Move `write_stacks(config, out)` (12 lines formatting `Config::stacks()` with `.disabled` regular-file checks via `holo_sys::fs::is_regular`) into `crates/holo-config` so both `holo-docker/src/stacks.rs` (`holo stack ls`) and `holo-agent/src/lib.rs` (`holo agent`) call one authoritative formatter.
- Dependency direction becomes:
  - `holo-agent` -> `holo-config`, `holo-log`, `holo-sys`
  - `holo-docker` -> `holo-agent` (for `guidance::offer`), `holo-cloudflare`, `holo-config`, `holo-log`, `holo-sys`
  - `holo-update` -> `holo-agent` (for `guidance::refresh`), `holo-config`, `holo-docker`, `holo-http`, `holo-log`, `holo-sys`
- Preserve the `guidance_version_matches_its_text` test (moving it to `crates/holo-agent/src/guidance.rs`) and keep `AGENTS.md`'s rule referencing it accurate.

*Alternative considered:* Leaving `guidance.rs` in `holo-docker`. Rejected because `holo-agent` exists specifically for coding-agent instructions, and keeping `guidance.rs` in `holo-docker` forces `holo-agent` to pull in `holo-docker`, `holo-cloudflare`, and `holo-http`.

### 2. Extract `crates/holo-docker/src/controllers.rs` from `deploy.rs`

Move `Targets`, `controller_targets`, `attach_controllers`, `attach_controllers_for`, `discover_kind`, `check_controller`, `controller_rows`, `controllers_to_attach`, `controllers_on`, and `is_unattachable_mode` from `crates/holo-docker/src/deploy.rs` into `crates/holo-docker/src/controllers.rs`. `Deployment` calls narrow methods on `controllers` during `start()`, keeping `deploy.rs` focused on the `up` / `down` / `config` pipeline.

### 3. Split `crates/holo-backup/src/config_archive.rs`

Convert `config_archive.rs` (927 prod LOC) into a `crates/holo-backup/src/config_archive/` directory with:
- `mod.rs`: shared constants and public entry points (`write`, `restore`, `protect_run`).
- `backup.rs`: `write`, `append_config`, `write_stack`, `write_stack_entry`, `append_file`.
- `restore.rs`: `plan`, `Stage`, conflict detection, and apply logic.

This mirrors the existing `archive.rs` / `extract.rs` separation for app data.

### 4. Shared backup run summary helpers in `holo-backup::overview`

Notice `openspec/specs/terminal-ui/spec.md` (`Scenario: Download with a partial copy`) explicitly requires the TUI to show `<run>.partial` and `<run>` separately so selecting the remote run reports `"An unfinished copy is in backup_dir. Remove it first."`, whereas `holo backup ls --all` (`combined.rs`) merges `<run>.partial` under the base timestamp key.

To eliminate duplicated matching rules without altering either observable behavior, expose a small helper in `crates/holo-backup/src/overview.rs` (such as `RemoteCopy` / `run_base_name` and `has_partial_copy`) and reuse it across `combined.rs` and `crates/holo-tui/src/backups.rs`.

### 5. Typed `BackupMode` and parameter context structs

- In `crates/holo-backup/src/run.rs`, replace `&'static str` backup mode strings (`"snapshot"`, `"stopped"`, `"live"`) with `enum BackupMode { Snapshot, Stopped, Live }` implementing `as_str(self) -> &'static str` and `is_snapshot` / `stops` helpers.
- In `crates/holo-backup/src/restore.rs`, introduce `struct RestoreContext<'a> { config, data, remap, discard, interrupt }` (and `PlanContext<'a>` for `plan_apps` / `plan_app`), reducing 6–7 parameter functions to 2–3 parameters.
- In `crates/holo-backup/src/walk.rs`, introduce `struct Walker<'a> { source, snapshot, exclude, mounts, send, vanished }` and `struct EntryFlags { snapshot, mounted, ignored }` (or small enum), removing 6–7 parameter functions and three adjacent `bool` arguments in `record`.
- In `crates/holo-docker/src/ingress.rs`, group `(name, service, kind, hostname, port, host_mode)` passed into `route_labels` into `struct RouteTarget<'a>`.
- In `crates/holo-backup/src/config_archive/restore.rs`, group `plan`'s parameters (`overwrite`, `identical_original`, `time`, `skipped`) into a `Planner` struct.
- In `crates/holo-config/src/key.rs`, extract `check_simple_name(name, value)` and split `Key::validate` into small helpers (`check_backup_key`, `check_network_key`, `check_id_key`).
- Delete the unused `write` helper in `crates/holo-docker/src/infra.rs` tests.

### 6. Secret handling

No secret flows change. `write_stacks` reads only stack names, paths, and `.disabled` files — never `env.toml` or `.env`. `RestoreContext` and `RouteTarget` carry references to existing config/service types and never log secrets or resolved Compose JSON.

## Risks / Trade-offs

- [Risk] Moving `guidance.rs` moves the pinned hash test `guidance_version_matches_its_text` and `guidance.md` path referenced in `AGENTS.md`. → Mitigation: Update `AGENTS.md` in the same change and keep the test name identical so `cargo test guidance_version_matches_its_text` still matches.
- [Risk] Reusing shared helpers between `combined.rs` and `holo-tui/src/backups.rs` could accidentally merge `<run>.partial` in the TUI table. → Mitigation: Keep `holo-tui`'s existing unit tests (including partial-copy download refusal) untouched and passing.
