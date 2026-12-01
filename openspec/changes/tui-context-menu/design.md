# Design

## Context

`state.rs` already turns a key into an `Action` through the catalog:
`shortcut` finds the command's entry, `make_form` fills the stack and
service from the selection, and `Form::submit` builds the action.
`request` then asks for confirmation or dispatches it. Mouse events
already reach `state::mouse`, and `screen.rs` records where each pane
and row is drawn.

## Goals

Show the commands of one row, with the exact command each one runs, and
run them through the existing request path. Keep the menu's choice of
items a pure function that unit tests can check.

## Decisions

- **Items.** A new module `menu.rs` builds the menu from the selected
  stack and service rows. It holds a title, an anchor position, the
  items and the selected item. Each item has a name, an optional key
  label and either an `Action` or "open the command list".
  - Stack row, title `<stack>`: Check (`c`), Start (`u`), Stop (`d`),
    Enable stack or Disable stack (from the stack's enabled state), More
    commands… (`:`).
  - Service row with a folder, title `<stack>/<service>`: Turn on or Turn
    off (Space), Edit override, Check stack (`c`), Start stack (`u`),
    Stop stack (`d`), More commands… (`:`).
  - Helper row, title `<stack>/<name>`: Check stack, Start stack, Stop
    stack, More commands….
- **Building actions.** Items build each `Action` the way `shortcut`
  does: find the catalog entry, fill the form from the selection, submit.
  An item whose action can't be built is left out. The menu shows each
  action's `Display`, `holo docker up <stack>` for example.
- **Opening.** A right-click (`Down(Right)`) on a stack or service row
  focuses that pane, selects the row, and opens the menu with its top-left
  corner at the pointer. Enter, with the Stacks or services pane focused
  and a row selected, opens it beside the selected row. Neither opens
  the menu while a dialog is open, while the screen is too small, or
  while an action runs; in the last case the footer shows the hint the
  action keys show. A right-click anywhere else does nothing.
- **Drawing.** `dialogs.rs` draws the menu as an overlay, moved left or
  up so it stays inside the screen, and records its item rows in
  `App` for hit tests.
- **Input.** The menu is a dialog: `dialog_key` handles it.
  - ↑/↓, Home/End and the wheel move the selection. Moving the pointer
    over an item selects it.
  - Enter or a left-click on an item closes the menu and runs the item
    through `request`, or opens the command list for More commands….
  - Esc, Ctrl-C, or a click outside the menu closes it. A right-click on
    another row while the menu is open closes it and opens that row's
    menu.
  - `q` closes the screen as it does on the main screen.
- **Help.** `dialogs.rs` adds one line for the menu. The help dialog
  must still fit in the minimum screen size.

## Trade-offs

The menu repeats commands that keys already run, so a keyboard user gains
little. It names each key so that the menu also teaches the keys.
