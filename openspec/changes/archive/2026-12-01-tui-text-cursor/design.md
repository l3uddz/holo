# Design

## Context

In `holo-tui`, `form.rs` handles text edits. It appends characters and
removes them from the end. The filter uses the same editing code.
`dialogs.rs` draws both inputs as single rows.

## Goals / Non-Goals

Show the insertion point in the active text input. Keep the current keys,
command arguments, and command preview.

## Decisions

In `dialogs.rs`, fit the end of the visible text into the input row and
reserve a cell for the cursor. Measure the text in terminal columns and keep
whole characters when clipping. For a form field, use the list offset after
drawing to find the active row. If an empty field shows a default, put the
cursor at the start of the value.

The other dialogs and the small-terminal screen leave the cursor hidden.
The forms omit secret arguments. Cursor drawing uses visible input text
and emits no logs or command output.

## Risks / Trade-offs

When text exceeds its row, the user sees its end while editing. The
command preview can still wrap below the fields.
