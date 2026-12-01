# Proposal

## Why

The Dockflare template sets its UI route with Dockflare labels. The route
column in `holo tui` leaves this route blank. This change delivers issue #123.

## What Changes

- Show the Dockflare hostname as a `tunnel` route when the container enables
  the route and has no holo ingress hostname.
- Give a holo ingress hostname and its route kind priority.

**Non-goals:**
- Dockflare's indexed labels, such as `dockflare.0.hostname`;
- reading Dockflare's own state or its access groups;
- any change to the templates or to the routes holo plans.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `terminal-ui` gains a Dockflare route fallback in the stack and service view.

## Impact

Only the route display in `holo tui` changes. This change adds no options,
preferences, environment variables, or generated files.

The source changes are in the Docker overview and its tests. The TUI guide
and terminal UI spec describe the route display.

## Non-goals

This change covers display only. Existing stacks deploy the same way, and
the templates and route setup stay as they are.
