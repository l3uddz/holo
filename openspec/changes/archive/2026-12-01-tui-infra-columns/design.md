# Design

## Context

The ROUTE layout gives ENABLED and CONTAINER fixed widths. TEMPLATE gives up space only if it can cover the full shortfall.

## Goals / Non-Goals

Give service names and routes room when the other columns have spare space. Keep the rules for hiding columns and sizing the table when ROUTE is hidden.

## Decisions

- In `holo-tui`'s `screen` module, start with the usual column widths. If SERVICE and ROUTE need more room, take only the space they need. This keeps the usual widths when the names and routes already fit.
- Take padding from visible TEMPLATE, then CONTAINER, then ENABLED. Measure the same text the table draws, including suffixes. Give the extra space to the existing SERVICE and ROUTE sizing rule.
- The layout uses the service rows already on screen. It adds no reads, logs or command output.

## Risks / Trade-offs

A long route or wide status entries can use all the available space. The table keeps the ellipsis for shortened names and routes.
