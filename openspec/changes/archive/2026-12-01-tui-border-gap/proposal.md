# Proposal

## Why

The last column in the services pane can touch the right border. GitHub issue
#158 asks for a space there, like the space between columns.

## What Changes

- Leave one blank cell before the right border on every services table row.
- Keep the full infra service names and route visible at 120 columns beside a
  Stacks pane up to 28 columns wide.

## Capabilities

### Modified Capabilities

- `terminal-ui` sets the right-hand gap in the services table.

## Impact

The change affects only the display of `holo tui`. Options, preferences,
generated files, and stack deployment are outside its scope.
