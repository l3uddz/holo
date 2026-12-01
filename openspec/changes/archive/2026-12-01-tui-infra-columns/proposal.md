# Proposal

## Why

At 120 columns, a wide Stacks pane can cut off the `infra` service names and the Dockflare route. GitHub issue l3uddz/holo#147 calls for using the space left over in the other columns.

## What Changes

- Let SERVICE and ROUTE use spare space in TEMPLATE, CONTAINER and ENABLED when their text needs more room.
- Update the TUI guide to explain when holo shortens names and routes.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `terminal-ui` shares spare space between the visible service table columns.

## Impact

The change applies to the services pane of `holo tui`. The scope is the display. Commands, options, preferences and generated files stay the same. Existing stacks deploy as before.
