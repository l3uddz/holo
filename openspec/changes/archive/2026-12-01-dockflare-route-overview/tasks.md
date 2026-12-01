# Tasks

## 1. Route overview and guide

- [x] 1.1 `fix(tui): show the route of raw Dockflare labels` extends the single Docker query and covers the fallback, priority, disabled routes, and strict field count with unit tests and a fake Docker test in `crates/holo/tests/cli.rs`.
- [x] 1.2 `docs(tui): describe the route of raw Dockflare labels` updates the ROUTE entry in `docs/tui.md` to match the overview.

## Workflow follow-up

- Sync the terminal UI spec and archive the change as `chore(openspec): archive the dockflare route overview change`.
- Run `openspec validate --all --strict`.
- Run `mise run ci`.
