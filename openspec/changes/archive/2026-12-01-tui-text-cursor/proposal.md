# Proposal

## Why

In issue #136, the terminal cursor stays hidden when the command list filter or a form text field has focus. Users need to see where the next character will go.

## What Changes

- Show the cursor at the end of the focused text input. Keep the end visible when the input is too wide for its row.
- Hide the cursor on other controls and screens.
- Keep the command syntax, editing keys, preferences, and generated files as they are.

## Capabilities

### New Capabilities

### Modified Capabilities

- `terminal-ui` gains requirements for cursor visibility and position.

## Impact

The change affects the `holo tui` dialogs and their user guide. Existing stacks deploy the same way.
