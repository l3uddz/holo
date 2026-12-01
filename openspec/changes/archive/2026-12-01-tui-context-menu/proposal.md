# Proposal

## Why

A mouse user can select a stack or service in `holo tui`, but can only
run its commands with single-letter keys or the command list. Issue
l3uddz/holo#133 asks for a right-click menu that shows and runs the
commands of a row.

## What Changes

- A right-click on a stack or service row selects it and opens an action
  menu at the pointer. Enter opens the same menu for the selected row.
- The menu lists the commands of that row. Each item shows its name, its
  key when it has one, and the exact `holo` command it runs.
- An item runs through the same path as its key or the command list, so
  confirmation and terminal hand-off stay the same.
- Help and `docs/tui.md` describe the menu.

## Non-goals

No new holo command, option or preference. No menu outside the stack and
service rows. No submenus.

## Capabilities

### Modified Capabilities

- `terminal-ui` gains the action menu, and mouse navigation lets a click
  act inside that menu.

## Impact

The change affects the `holo tui` command, its code in `crates/holo-tui`
and CLI tests, the terminal UI spec, and `docs/tui.md`. It adds no
command, option, preference, environment variable, or generated file.

Existing stacks deploy the same way.
