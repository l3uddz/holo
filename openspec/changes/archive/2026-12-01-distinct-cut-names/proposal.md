# Proposal

## Why

In [issue #124](https://github.com/l3uddz/holo/issues/124), the services table can show the same prefix for several Dockflare services at 100 columns. The table also gives no sign that it cut the text.

## What Changes

- When ROUTE is visible, `holo tui` shares the available space between SERVICE and ROUTE based on their text.
- The table ends a shortened service name or route with `…`.
- When every template entry leaves room in TEMPLATE, SERVICE and ROUTE may use the columns it has to spare. TEMPLATE text is never cut.

## Capabilities

### Modified Capabilities

- `terminal-ui` covers column widths and shortened text in the services table.

## Impact

The change affects the services table in `holo tui`, its render tests, and the guide in `docs/tui.md`. It adds no options, preferences, environment variables, or generated files. Existing stacks deploy the same way.

## Non-goals

Changing which columns appear at each width, renaming services, or changing how holo manages routes is outside this change.
