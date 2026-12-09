## Tasks

- [x] 1.1 `feat(backup): add backup show and backup rm commands` — Implement `crates/holo-backup/src/inspect.rs` with unit tests, wire `Show` and `Rm` into `crates/holo-backup/src/lib.rs`, and add end-to-end tests in `crates/holo/tests/backup.rs`.
- [x] 1.2 `feat(tui): route and confirm backup show and rm` — Add `backup show` and `backup rm` to `PANE_COMMANDS` and `backup rm` to `CONFIRM_COMMANDS` in `crates/holo-tui/src/action.rs` with unit tests.
- [x] 1.3 `docs(backup): document backup show and rm` — Update `docs/backup.md`, `docs/tui.md`, `crates/holo-agent/topics/backup.md`, `AGENTS.md`, sync delta specs into `openspec/specs/backup/spec.md` and `openspec/specs/terminal-ui/spec.md`, and run `openspec validate --all --strict` and `mise run ci`.
