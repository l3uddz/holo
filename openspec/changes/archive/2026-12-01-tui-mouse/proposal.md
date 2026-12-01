# Proposal

## Why

The mouse wheel can move the selected stack or service when the user
wants to read the Output pane. Issue l3uddz/holo#129 gives each pane
its own mouse controls.

## What Changes

- Capture the mouse while `holo tui` shows its screen.
- Use the wheel to scroll the pane under the pointer or move within
  the open dialog.
- Use a left click to focus a pane or select a visible row.
- Describe mouse controls and copying text in help and `docs/tui.md`.

## Non-goals

Drag, right clicks, and running commands with mouse input are out of scope.

## Capabilities

### Modified Capabilities

- `terminal-ui` gains mouse navigation and capture.

## Impact

The change affects the `holo tui` command, its code in `crates/holo-tui`
and CLI tests, the terminal UI spec, and `docs/tui.md`. It adds no
command, option, preference, environment variable, or generated file.

Existing stacks deploy the same way.
