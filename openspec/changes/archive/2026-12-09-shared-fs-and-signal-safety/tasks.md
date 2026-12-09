# Tasks

## 1. Create `holo-sys` leaf crate (`feat(sys): add shared filesystem, lock and signal primitives`)

- [x] 1.1 Create `crates/holo-sys` with workspace lints and wire it into `[workspace.dependencies]` in `Cargo.toml`, with zero dependencies on other `holo-*` crates.
- [x] 1.2 Implement `fs.rs` (`parent`, `parent_dir`, `hidden_sibling`, `sync_dir`, unique `create_new` atomic `replace` with configurable mode and directory sync, `remove_if_present`, `remove_existing`, `is_regular`, and `shell_path`) and unit tests covering symlink safety, private mode `0600`, cleanup on error, and `shell_path` quoting.
- [x] 1.3 Move directory-relative fd operations (`Dir`, `Entry`, `Version`, `FILE_LIMIT`, `ACL`, `read_rest`, `cannot_read`) from `crates/holo-docker/src/files.rs` into `crates/holo-sys/src/dir.rs` with their existing unit tests.
- [x] 1.4 Implement `lock.rs` (`open_lock` with `O_NOFOLLOW | O_CLOEXEC` mode `0600`, `try_lock`, `lock_waiting`), `process.rs` (`wait_exited_nowait`, `kill_group`), and `signals.rs` (once-only `ConditionalDefaults` RAII guard) with unit tests.

## 2. Adopt `holo-sys` for safe atomic writes and locks (`fix(docker): use unique symlink-safe temp files for atomic writes`)

- [x] 2.1 Update `crates/holo-config/src/save.rs` and `lock.rs` to delegate to `holo_sys::fs` and `holo_sys::lock`, ensuring `save::replace` syncs the parent directory after rename, and keep existing public re-exports if still needed by downstream crates until follow-up cleanup.
- [x] 2.2 Update `crates/holo-docker/src/files.rs` to delegate `write_atomic`, `Dir`, `Entry`, `Version`, and removal helpers to `holo-sys`, and add unit tests verifying that a symlink at `.<name>.tmp` is not followed and failed writes leave no temporary file.
- [x] 2.3 Update `crates/holo-update/src/install.rs` to use `holo_sys::fs::replace` (or `holo_sys::fs::sync_dir` and `parent_dir`) and `crates/holo-docker/src/git.rs` plus `crates/holo-backup/src/snapshot.rs` to share `holo_sys::fs::shell_path` (keeping snapshot recovery-hint formatting in line with existing tests).
- [x] 2.4 Add an end-to-end test in `crates/holo/tests/cli.rs` confirming that a symlink at `..compose.auto.labels.yml.tmp` is left untouched when `holo docker config` runs.

## 3. Unify signal handling and remove thread-local state (`refactor(docker): pass interrupt handle explicitly and share signal helpers`)

- [x] 3.1 Refactor `crates/holo-docker/src/interrupt.rs` to use `holo_sys::process::wait_exited_nowait`, `holo_sys::process::kill_group`, and `holo_sys::signals::ConditionalDefaults`, replacing `thread_local! static SESSION` with an explicit `Interrupt` handle threaded through `Deployment`, `Cmd`, `dns`, and `cleanup`.
- [x] 3.2 Update `crates/holo-docker/src/overrides.rs` (`EditorSignals`), `crates/holo-backup/src/signals.rs`, and `crates/holo-tui/src/terminal.rs` (`SessionSignals`) to reuse `holo_sys::process` and `holo_sys::signals::ConditionalDefaults`, removing repeated permanent `register_conditional_default` registrations.
- [x] 3.3 Run existing interrupt and TUI signal tests (`crates/holo/tests/cli.rs`, `backup.rs`, `holo-tui`) to confirm identical exit codes and messages.

## 4. Docs and verification (`docs(agents): document holo-sys crate in workspace layout`)

- [x] 4.1 Update `AGENTS.md` layout to document `crates/holo-sys` and the narrowed responsibilities of `crates/holo-config` and `crates/holo-docker/src/files.rs`.
- [x] 4.2 Sync delta specs into `openspec/specs/host-preferences/spec.md` and `openspec/specs/compose-generation/spec.md`, and run `openspec validate --all --strict`.
- [x] 4.3 Run `mise run ci`.
