## Why

In `holo tui` at 120 columns, the services table cut names: the SERVICE column got a fixed share of the width, so `autoheal-socket-proxy` showed as `autoheal-socket-pr` while ROUTE had room to spare (#118).

## What Changes

- The SERVICE column is as wide as the longest name of the selected stack. It grows past its old share only while the flexible columns beside it keep their room: ROUTE keeps 20 columns, or ENABLED and CONTAINER keep 28 between them when ROUTE is hidden.
- It never gets less than its old share, so narrow terminals look as before.
- `docs/tui.md` mentions it.

**Non-goals:**
- horizontal scrolling;
- any change to which columns show at each width.

**Commands, options, preferences and files:** changes `holo tui` only.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `terminal-ui`: a scenario for the service column under "Screen styles".

## Impact

`crates/holo-tui/src/screen.rs`, `docs/tui.md`.
