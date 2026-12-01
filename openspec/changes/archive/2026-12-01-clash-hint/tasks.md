## 1. Hint

- [x] 1.1 In `project.rs`, derive the folder's project name, find the registered stack of the other folder, and choose the hint. Pass the registry from `deploy.rs`. Add unit tests for the name rule, the registry lookup and each hint, and an end-to-end test in `crates/holo/tests/cli.rs`. Commit: `fix(docker): give the right fix in the project clash hint`.

## 2. Docs and checks

- [x] 2.1 Describe the hints in `docs/stacks.md`. Commit: `docs(stack): describe the project clash hints`.
- [x] 2.2 Run `openspec validate --all --strict` and `mise run ci`.
