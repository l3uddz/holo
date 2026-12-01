## 1. Plan

- [x] Reproduce issue #143 with a PTY and validate the plan with `openspec validate tui-hangup --strict`. Commit as `docs(openspec): plan the tui hangup exit`.

## 2. Implement

- [ ] Add the session checks and pane group cleanup. Cover PTY hangups and SIGTERM in `crates/holo/tests/cli.rs`. Update `docs/tui.md`. Commit as `fix(tui): exit when the terminal hangs up`.

## 3. Archive and verify

- [ ] Run the PTY regression tests five times. Sync the delta and archive the change. Validate all specs with `openspec validate --all --strict`. Commit as `chore(openspec): archive the tui hangup change`. Run `mise run ci`.
