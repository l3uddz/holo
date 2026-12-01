## Context

See [the proposal](proposal.md) for issue #128. In `holo-tui`,
`state.rs` routes key events and `dialogs.rs` draws the help overlay.

## Goals and non-goals

Use one dismissal path for both keys. Keep command execution and
terminal handoff outside the change.

## Decisions

- In `state.rs`, send a Ctrl-C press to the existing Esc handler when a
  dialog is open. The handler dismisses one dialog at a time, so a form
  returns to the same palette and a confirmation cancels in place.
- Dismiss the dialog before acting on a running command. If help is
  open while an action runs, the first press closes help. The next
  press on the main screen interrupts the action.
- Ignore Ctrl-C releases and repeats before they can dismiss a dialog
  or act on the main screen.
- If a resize hides a dialog, Esc and Ctrl-C can still dismiss it. The
  resize guard continues to block confirmation of a hidden prompt.
- In `dialogs.rs`, show the dialog shortcut and label the main screen
  shortcut separately. The key handler adds no logging or output for
  key events or form values.

## Verification

Use state-machine tests to check dialog transitions and effects. Use a
pseudo-terminal test to check that Ctrl-C closes a dialog in `holo tui`
and that the main screen still accepts input.
