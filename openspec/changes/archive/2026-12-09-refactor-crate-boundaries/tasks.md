# Tasks

## 1. Move agent guidance into `holo-agent` (`refactor(agent): move guidance module out of holo-docker`)

- [x] 1.1 Move `write_stacks` into `crates/holo-config` (using `is_stack_enabled` for `.disabled`) and delegate `holo-docker/src/stacks.rs` to it, verifying `cargo test -p holo-config -p holo-docker`.
- [x] 1.2 Move `guidance.rs` and `guidance.md` from `crates/holo-docker/src/` into `crates/holo-agent/src/`, drop `holo-docker` from `crates/holo-agent/Cargo.toml`, and wire `holo-docker` and `holo-update` to `holo_agent::guidance`, verifying `cargo test -p holo-agent -p holo-docker -p holo-update` and `guidance_version_matches_its_text`.
- [x] 1.3 Update `AGENTS.md` to document `guidance.rs` and `guidance.md` under `crates/holo-agent`.

## 2. Extract controller network attachment from `deploy.rs` (`refactor(docker): extract controller network management from deploy`)

- [x] 2.1 Create `crates/holo-docker/src/controllers.rs` containing `Targets`, controller network discovery, attach/detach, running-controller checks, and row parsing helpers from `deploy.rs`, and wire `Deployment` to call it; verify `cargo test -p holo-docker` and `cargo test --test cli`.
- [x] 2.2 Verify `write` test helper in `crates/holo-docker/src/infra.rs` (confirmed still used by `infra.rs` tests, kept) and update `AGENTS.md` with `controllers.rs`.

## 3. Split `config_archive` and tighten backup types (`refactor(backup): split config archive and replace stringly-typed modes`)

- [x] 3.1 Split `crates/holo-backup/src/config_archive.rs` into `crates/holo-backup/src/config_archive/{mod.rs,backup.rs,restore.rs}`, grouping `plan`'s parameters into a `Planner` struct, and verify `cargo test -p holo-backup` and `cargo test --test backup`.
- [x] 3.2 Replace `"snapshot"`, `"stopped"`, and `"live"` string checks in `crates/holo-backup/src/run.rs` with `enum BackupMode { Snapshot, Stopped, Live }` and verify `cargo test -p holo-backup`.
- [x] 3.3 Expose shared run-name and partial-copy helpers from `crates/holo-backup/src/overview.rs` and reuse them in `combined.rs` and `crates/holo-tui/src/backups.rs` while preserving both CLI and TUI partial-run behavior; verify `cargo test -p holo-backup -p holo-tui`.

## 4. Group multi-parameter functions and simplify config validation (`refactor(config): group multi-arg helpers and split key validation`)

- [x] 4.1 Introduce `RestoreContext` and `PlanContext` in `crates/holo-backup/src/restore.rs`, `Walker` and `EntryFlags` in `crates/holo-backup/src/walk.rs`, and `RouteTarget` in `crates/holo-docker/src/ingress.rs`, verifying each affected crate's unit tests.
- [x] 4.2 Extract `check_simple_name` and category helpers in `crates/holo-config/src/key.rs::validate` and verify `cargo test -p holo-config`.
- [x] 4.3 Update `AGENTS.md` for `config_archive/` and run `mise run ci`.
