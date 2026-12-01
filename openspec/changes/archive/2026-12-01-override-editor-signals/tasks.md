# Tasks

## 1. Handle editor signals

- [x] 1.1 Scope signal handling to the editor wait and reuse the skeleton cleanup. Add CLI tests for a hangup, termination before and after a save, and an editor that handles Ctrl-C. Update `docs/services.md`. Commit as `fix(docker): keep override cleanup when the editor gets a signal`.

## 2. Sync and archive

- [x] 2.1 Sync the service-management spec, archive the change, and validate all specs in strict mode. Commit as `chore(openspec): archive the override editor signals change`. Run `mise run ci`.
