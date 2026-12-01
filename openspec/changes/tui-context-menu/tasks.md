# Tasks

## 1. Action menu

- [ ] 1.1 Commit `feat(tui): open a menu of row commands on right-click`.
  Add `menu.rs` and wire it through `state.rs`, `dialogs.rs` and
  `lib.rs`. Check in unit tests: the items for a stack, an enabled and a
  disabled service, a helper row and a disabled stack; right-click and
  Enter open the menu and select the row; keys, wheel, pointer motion and
  clicks; up and down still ask for confirmation; Edit override hands
  off; Esc, Ctrl-C and a click outside close the menu; no menu while an
  action runs, while a dialog is open or on a too-small screen. Draw the
  menu at a screen edge with the `ratatui` test backend. In the CLI pty
  test, send an SGR right-click and check that the menu shows.

## 2. Documentation

- [ ] 2.1 Commit `docs(tui): describe the action menu`. Add the menu to
  the keys table and the mouse section of `docs/tui.md`, and to help.

## Workflow follow-up

- Sync and archive the change with
  `chore(openspec): archive the tui action menu change`.
- Run `openspec validate --all --strict`.
- Run `mise run ci`.
