## 1. List and toggle

- [x] 1.1 Show every service of a disabled stack as `disabled` in `holo docker ls`. Make `holo docker enable` and `disable` name `holo stack enable` for a disabled stack. Update the end-to-end tests in `crates/holo/tests/cli.rs`. Commit: `fix(docker): show services of a disabled stack as disabled in ls`.

## 2. Docs and checks

- [x] 2.1 Update `docs/stacks.md`. Commit: `docs(stack): describe services of a disabled stack`.
- [x] 2.2 Run `openspec validate --all --strict` and `mise run ci`.
