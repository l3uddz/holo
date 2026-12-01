## Context

`Columns` in `crates/holo-tui/src/screen.rs` picks the table columns from the screen width. SERVICE was `Fill(2)` against ROUTE's `Fill(3)`.

## Decisions

- **`Columns::new`** takes the table width and the rows. From the table width, it subtracts the fixed columns (14, 17 and 19) and the gaps between columns, which leaves the flexible width.
- **SERVICE** gets the longest name, clamped between the header width and a limit. The limit is the larger of two values:
  - its old share: two fifths of the flexible width with ROUTE, or one quarter without;
  - the flexible width minus the room the other flexible columns keep: 20 with ROUTE, or 28 without.
- **SERVICE is a `Length`.** ROUTE stays `Fill`, and without ROUTE, ENABLED and CONTAINER are `Fill(1)` each.

## Risks / Trade-offs

- A stack with a long name and a long hostname still cuts one of them at 100 columns. That is the same as before.
- No secret is involved.
