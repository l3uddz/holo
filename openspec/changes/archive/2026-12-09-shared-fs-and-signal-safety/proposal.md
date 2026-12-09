# Proposal

## Why

Safe file writing and signal-aware child process reaping are implemented in several places with uneven safety guarantees. In `holo-docker`, generated Compose files and new service files write to a fixed `.<name>.tmp` path without `create_new`, which follows a symbolic link at that path, can race with another process, and leaves the temporary file behind after an error. In `holo-config`, `save::replace` syncs the new file before rename but omits `sync_dir` on its parent directory. Meanwhile, four modules duplicate `signal_hook` registration and PID-reserving `waitid(NOWAIT)` plus `kill_process_group` reaping, and `holo-docker`'s `interrupt.rs` relies on `thread_local!` global state instead of explicit inputs.

There is no GitHub issue for this change.

## What Changes

- Add a small shared internal crate `holo-sys` for OS-level file and process primitives shared across crates:
  - atomic file writes through a unique sibling temporary file (`create_new`, never following a link, cleaned up on error, optional file permissions and directory fsync);
  - directory-relative fd operations (`Dir`, `Entry`, `Version`) moved out of `holo-docker/src/files.rs`;
  - `parent_dir`, `sync_dir`, `shell_path`, and advisory file lock helpers moved out of `holo-config` and duplicated call sites;
  - PID-reserving process-group reaping (`waitid(EXITED | NOWAIT)` before releasing locks and reaping) and once-only conditional default signal registration.
- Update `holo-docker`'s atomic writes (`.compose.auto.labels.yml`, `.compose.auto.networks.yml`, `.compose.auto.ingress.yml`, and `compose.yml` created by `holo docker new`) to use the unique `create_new` writer with cleanup on error.
- Update `holo-config`'s safe saves (`config.toml` and `env.toml`) to sync the parent directory after renaming the new file into place.
- Unify `shell_path` formatting across `holo-docker` and `holo-backup` so command hints quote paths consistently.
- Replace `thread_local!` session state in `holo-docker/src/interrupt.rs` with an explicit interrupt handle passed to deployment and command execution, and reuse the shared process-group reaping and signal-default registration across `holo-docker`, `holo-backup`, `holo-docker/src/overrides.rs`, and `holo-tui`.

No command, option, preference (`holo config` key or `HOLO_*` variable), or generated file name is added, changed, or removed. Existing stacks deploy the same way. No migration note is needed.

### Non-goals

- Moving `guidance.rs` out of `holo-docker`, splitting `deploy.rs` or `config_archive.rs`, or refactoring backup domain types (planned in `refactor-crate-boundaries`).
- Adding per-stack deployment locks (planned in `docker-stack-lock`).
- Changing the exit codes, log icons, or user-visible error messages of interrupted commands.
- Replacing `tempfile` in `holo-backup` staging directories or `holo-update` archive downloads where `NamedTempFile` or `TempDir` is already appropriate.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: `Safe saves` also syncs the config file's parent directory after the rename so the update survives a power loss.
- `compose-generation`: generated Compose files are written atomically through a unique sibling temporary file that never follows a symbolic link and is removed if the write or rename fails.

## Impact

- New crate `crates/holo-sys` wired into `[workspace.dependencies]` in `Cargo.toml`.
- Updated internal crates: `holo-config`, `holo-docker`, `holo-backup`, `holo-update`, `holo-tui`.
- Tests: unit tests in `crates/holo-sys`, updated atomic-write tests in `crates/holo-docker/src/files.rs` and `crates/holo-config/src/save.rs`, and existing end-to-end suites (`cli.rs`, `backup.rs`, `update.rs`).
- Docs: update the workspace layout in `AGENTS.md` to document `crates/holo-sys` and its role.
