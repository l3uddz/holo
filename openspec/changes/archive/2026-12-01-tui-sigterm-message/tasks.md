## 1. Implement

- [x] 1.1 Record SIGHUP and SIGTERM in separate flags and name the reason in `check_session`.
- [x] 1.2 Check the SIGTERM message in the PTY test in `crates/holo/tests/cli.rs`, and keep the hangup tests on `terminal`.
- [x] 1.3 Describe both messages in `docs/tui.md`.

## 2. Archive and verify

- [x] 2.1 Sync the delta, archive the change and run `openspec validate --all --strict`.
- [x] 2.2 Run `mise run ci`.
