# Tasks

## 1. Services table

- [x] 1.1 Reserve one cell before the right border and describe it in the TUI
  guide. Check the heading and service rows in the test buffer at 60, 79,
  80, 100, 120, and 160 columns. Check both wide Stacks pane layouts and
  run the 120-column terminal test with fake Docker. Run `mise run ci`.
  Commit as `fix(tui): keep a gap before the services pane border`.

## Workflow follow-up

- Sync the terminal UI spec and archive this change. Run
  `openspec validate --all --strict`.
- Commit as `chore(openspec): archive the tui border gap change`.
