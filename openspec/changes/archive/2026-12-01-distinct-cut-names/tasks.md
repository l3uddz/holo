# Tasks

## 1. Services table

- [x] 1.1 Share space between SERVICE and ROUTE and mark shortened cells. Run render tests for the full screen and inspect the output at 120, 100, 80, and 60 columns. Commit as `fix(tui): keep cut service names distinct`.

## 2. Guide

- [x] 2.1 Update the column description in `docs/tui.md` and compare it with the render tests. Commit as `docs(tui): describe how the table cuts names`.

## Workflow follow-up

- Sync the terminal UI spec, archive the change, and run `openspec validate --all --strict`. Commit as `chore(openspec): archive the distinct cut names change`.
- Run `mise run ci`.
