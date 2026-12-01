# Tasks

Each task is one commit. Commit subjects follow AGENTS.md.

## 1. Shared backup summaries

- [x] 1.1 Add `crates/holo-backup/src/overview.rs` as in the design: `local_runs`, `remote_runs` (quiet `rclone lsf` without the signal tracker, stderr captured, filter variables removed), `schedule` and `size`. Make `verify::ls`, the remote listing of `holo backup ls --remote` and `holo backup schedule show` print from it, with unchanged output. Unit tests: an unreadable manifest gives `unreadable`, the merge-free remote parse, the schedule result mapping. The existing end-to-end tests in `crates/holo/tests/backup.rs` must pass unchanged. Add one end-to-end check that `remote_runs` keeps rclone's stderr off the terminal if a CLI path can show it; otherwise a unit test of the quiet command (stderr piped, filter variables removed). Commit: `refactor(backup): share run, remote and schedule summaries`.

## 2. Backups view

- [x] 2.1 Add the `holo-backup` dependency to `crates/holo-tui`, and `crates/holo-tui/src/backups.rs` with the view state, the row merge of the design, and the remote list thread (one at a time, one queued rerun, five-minute rule, results over a channel). Extend `refresh.rs` to load local runs and the schedule while the view shows. Draw the view in `screen.rs` (summary lines, table, `fit_cell` for long text) and add `b`, focus and Tab handling in `state.rs`, and the keys of the help. Tests with the `ratatui` test backend: summary lines for no remote, `listing…`, an error and a finished list; rows `local`, `remote` and `both`; `b` toggling and keeping the stack selection; the five-minute rule and `r`, with an injected list function so no real `rclone` runs. Commit: `feat(tui): show backups in a backups view`.
- [ ] 2.2 Add the run actions: `c`, `u`, `v`, `d`, Enter and the run menu in `menu.rs`, with the footer hints for keys that do not apply, and a remote list request when a command ends. Tests: each key on a local, remote-only and `both` row, the menu items, confirmation for create, upload and restore, and the commands they build. Commit: `feat(tui): act on backup runs from the backups view`.

## 3. Docs and checks

- [ ] 3.1 Add "Backups view" to `docs/tui.md` (what it shows, the keys, when the remote list runs) and list `b` in the keys table. Update `AGENTS.md`: `overview.rs` in `holo-backup`, `backups.rs` in `holo-tui`, and that `holo-tui` uses `holo-backup`. Verify with `mise run links`. Commit: `docs(tui): describe the backups view`.
- [ ] 3.2 Run `openspec validate --all --strict` and `mise run ci`, and fix what they find.
