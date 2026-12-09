## Tasks

- [x] 1.1 `feat(system): add holo system doctor command` — Implement `crates/holo-system/src/doctor.rs` with unit tests, share btrfs check helper from `btrfs.rs`, wire `Doctor` in `crates/holo-system/src/lib.rs` and `crates/holo/src/main.rs`, and add end-to-end tests in `crates/holo/tests/system.rs`.
- [x] 1.2 `feat(tui): route system doctor to the output pane` — Add `system doctor` to `PANE_COMMANDS` and unit tests in `crates/holo-tui/src/action.rs`.
- [x] 1.3 `docs(system): document holo system doctor` — Update `docs/host-setup.md`, `docs/tui.md`, `crates/holo-agent/topics/overview.md`, `AGENTS.md`, add `openspec/specs/system-doctor/spec.md`, update `openspec/specs/terminal-ui/spec.md`, and run `openspec validate --all --strict` and `mise run ci`.
