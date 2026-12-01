# Tasks

## 1. Mouse controls

- [x] 1.1 Commit `feat(tui): scroll and focus panes with the mouse`.
  Wire capture and mouse events through the TUI. Check pane movement,
  dialog input, row clicks, and output follow in unit tests. Exercise
  capture and quit in the CLI tests. Send SGR mouse events in an
  isolated Python terminal and check the screen and capture codes.

## 2. Documentation

- [x] 2.1 Commit `docs(tui): describe the mouse in the terminal UI`.
  Check the TUI page describes wheel, click, and text selection.

## Workflow follow-up

- Sync and archive the change with
  `chore(openspec): archive the tui mouse change`.
- Run `openspec validate --all --strict`.
- Run `mise run ci`.
