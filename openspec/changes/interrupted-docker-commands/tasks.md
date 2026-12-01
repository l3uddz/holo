## 1. Implementation

- [x] 1.1 Commit `fix(docker): name the signal that interrupts up, down or config`. Add scoped signal handling, child cleanup, and interruption checks. Update the fake Docker tests, deployment docs and agent guide. Run the signal tests five times and run `mise run ci`.

## 2. Archive

- [ ] 2.1 Commit `chore(openspec): archive the interrupted docker change`. Sync the deployment spec, archive this change, and run `openspec validate --all --strict` and `mise run ci`.
