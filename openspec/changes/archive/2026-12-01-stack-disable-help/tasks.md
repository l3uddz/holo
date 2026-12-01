## 1. Help

- [x] 1.1 Add the `infra` paragraph to the doc comment of `holo stack disable`, and an end-to-end test in `crates/holo/tests/cli.rs` that `--help` shows it and `-h` does not. Commit: `docs(stack): mention the infra warning in stack disable help`.

## 2. Checks

- [x] 2.1 Run `openspec validate --all --strict` and `mise run ci`.
