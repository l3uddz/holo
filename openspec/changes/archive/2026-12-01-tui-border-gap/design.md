# Design

## Context

The services table fills the inside of the pane. When ROUTE is hidden,
the table divides the space left after SERVICE between ENABLED and CONTAINER.

## Decisions

In `holo-tui`'s `screen` module, give the table one less cell across than
the pane interior. Use that same width to size the columns. The existing
padding rules give space back to SERVICE and ROUTE when they need it.

The row highlight ends at the gap. The full row inside the pane remains
clickable. The change uses the same table data and adds no output that
could expose stored values.

## Checks

Check the rightmost cell of the header and every service row in a test
buffer. Also check the two wide Stacks pane layouts at 120 columns and run
the terminal session with fake Docker.
