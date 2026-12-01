# Tasks

## 1. Fit service names and routes

- [x] 1.1 Reclaim spare space in the visible columns and update `docs/tui.md`. Check the two wide Stacks pane cases, the 100- and 80-column layouts, the default widths, and the wider status entries with the TUI test backend. Check the binary in a test terminal with fake Docker. Commit as `fix(tui): fit infra service names at 120 columns`. Run `mise run ci`.

## Workflow follow-up

- Sync and archive the change. Commit as `chore(openspec): archive the tui infra columns change`.
- Run `openspec validate --all --strict` and `mise run ci`.
