## 1. Log

- [x] 1.1 Defer the generate line of `up` until the project check passes, and log it at debug level in `down` and `resolved`. Add an end-to-end test in `crates/holo/tests/cli.rs`. Commit: `fix(docker): log the generate line only when up goes ahead`.

## 2. Docs and checks

- [x] 2.1 Update `docs/deploy.md`. Commit: `docs(docker): say when holo logs the generate line`.
- [x] 2.2 Run `openspec validate --all --strict` and `mise run ci`.
