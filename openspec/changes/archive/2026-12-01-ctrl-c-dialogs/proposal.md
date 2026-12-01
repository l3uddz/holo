## Why

In [#128](https://github.com/l3uddz/holo/issues/128), pressing Ctrl-C to
leave the `env set` form closed the whole terminal UI.

## What Changes

- In `holo tui`, Ctrl-C dismisses the current dialog just as Esc does.
- The help overlay and `docs/tui.md` describe the shortcut.

## Non-goals

The main screen still uses Ctrl-C to interrupt a running action or quit
when idle. Commands that get the terminal still receive Ctrl-C directly.

## Capabilities

### Modified Capabilities

- `terminal-ui` describes dialog dismissal and when Ctrl-C interrupts or quits.

## Impact

This change updates key handling and help in `holo-tui`, its tests, the
terminal UI guide, and the terminal UI spec. It adds no commands, options,
preferences, environment variables, or generated files.

Existing stacks deploy the same way.
