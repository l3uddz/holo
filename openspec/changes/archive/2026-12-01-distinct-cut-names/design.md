# Design

## Context

The `screen` module in `holo-tui` sets the widths and builds the cells of the services table. See the proposal for the problem at 100 columns.

## Goals / Non-Goals

Keep the widths at which the table hides columns and preserve the space for status text.

## Decisions

- In `screen`, measure the text in SERVICE and ROUTE, including the headers. Share the space left after the other columns and gaps.
- Use spare padding from TEMPLATE if it lets both SERVICE and ROUTE show in full. The infra table at 120 columns needs four of these columns.
- Round the proportional width up for SERVICE so the extra whole column can distinguish names with a common prefix. Apply the two-fifths floor and the cap at the width SERVICE needs.
- Give SERVICE any space that ROUTE cannot use up to the width SERVICE needs. Give ROUTE the space left after SERVICE. Keep the existing SERVICE rule when ROUTE is hidden.
- Cut at character boundaries and reserve one column for the ellipsis. Use the table library's measurements so wide characters fit.
- Use the service names and routes already displayed by the table. The change adds no input or output that carries secrets.

## Risks / Trade-offs

Names with a long common prefix can still look the same when the terminal is very narrow. Check the layout at 60, 80, 100, and 120 columns with render tests.
