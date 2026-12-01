# Proposal

## Why

Issue #143 reports that `holo tui` can stay alive after its terminal closes.
If the kernel ends holo with SIGHUP, a command in the Output pane can keep running.

## What Changes

- End `holo tui` with an error when terminal input or output fails, or when it receives SIGHUP or SIGTERM.
- Restore the terminal where possible and stop any command still running in the Output pane.

## Capabilities

### Modified Capabilities

- `terminal-ui` covers how a terminal session ends on hangup or SIGTERM.

## Impact

The change affects `holo tui`. It adds no commands, options, preferences, or generated files.
Existing stacks deploy the same way and need no migration.
Commands that take over the terminal keep their existing job control.
