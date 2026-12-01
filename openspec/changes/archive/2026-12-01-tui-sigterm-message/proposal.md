# Proposal

## Why

Issue #148 reports that `holo tui` prints `✗ terminal session ended` after
SIGTERM, although the terminal did not hang up. holo records SIGHUP and
SIGTERM in one flag, so it cannot tell them apart.

## What Changes

- Record SIGHUP and SIGTERM apart.
- Name the reason in the error: `terminal session ended` when the terminal
  hangs up, fails or reaches EOF, and `received SIGTERM` when only SIGTERM
  arrived.

## Capabilities

### Modified Capabilities

- `terminal-ui` names the reason when a terminal session ends.

## Impact

The change affects only the error message of `holo tui`. The exit status,
the terminal restore and the stop of the Output pane command stay the same.
It adds no commands, options, preferences or generated files. Existing
stacks need no migration.
