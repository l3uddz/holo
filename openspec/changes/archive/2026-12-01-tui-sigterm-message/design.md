# Design

## Context

`SessionSignals` in `crates/holo-tui/src/terminal.rs` registers SIGHUP and
SIGTERM on one `ended` flag. `check_session` fails with
`terminal session ended` when that flag is set or when `poll` reports an
event on stdin or stdout.

## Decisions

- Keep two flags: `hangup` for SIGHUP and `terminated` for SIGTERM.
- Check the hangup first. A closed terminal or SIGHUP gives
  `terminal session ended`, even when SIGTERM also arrived, because the
  hangup is then the cause. Otherwise SIGTERM gives `received SIGTERM`.
- SIGHUP keeps the hangup message, because SIGHUP means that the terminal
  hung up.

## Risks

None beyond the wording. The exit path is the same for both messages.
