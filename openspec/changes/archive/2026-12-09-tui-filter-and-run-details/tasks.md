## Tasks

- [x] 1.1 `feat(tui): add details and remove actions for backup runs` — Add `remove_local` to `RunRow`, add `RunAction::Show` (`i` / "Details") and `RunAction::Remove` (`x` / "Remove local") in `crates/holo-tui/src/{backups,menu,state}.rs`, update footer/help labels, and add unit tests.
- [x] 1.2 `feat(tui): add incremental slash filter for list panes` — Add `PaneFilter` and visible-row helpers across `crates/holo-tui/src/{state,backups,screen,dialogs,lib}.rs` with keyboard, mouse, cursor, title, empty-match, and refresh handling plus `ratatui` backend unit tests.
- [x] 1.3 `docs(tui): document pane filter and backup run details` — Update `docs/tui.md`, sync `openspec/specs/terminal-ui/spec.md`, and verify with `openspec validate --all --strict` and `mise run ci`.
