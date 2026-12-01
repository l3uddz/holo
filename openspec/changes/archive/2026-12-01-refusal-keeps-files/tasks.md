## 1. Put back the files

- [x] 1.1 Add `Snapshot` to `files.rs`. Take it in `up`, `down` and the checks of `access`, and put the files back on a refusal. Add a unit test, and end-to-end tests in `crates/holo/tests/cli.rs` and `access.rs`. Commit: `fix(docker): leave generated files alone when up or down refuses`.

## 2. Docs and checks

- [x] 2.1 Update `docs/stacks.md`. Commit: `docs(stack): say that a refusal leaves the generated files`.
- [x] 2.2 Run `openspec validate --all --strict` and `mise run ci`.
