# Design

## Context

Crossterm reports mouse coordinates when capture is on. The `ratatui` crate can
scroll a list or table as it draws the selected row. It restores
raw mode and the alternate screen when it handles a panic.

## Goals

Use the drawn positions for hit tests. Keep terminal I/O outside the
state machine.

## Decisions

- In `holo-tui`, `screen.rs` records pane bounds and clickable row areas
  in the app. It reads the row offsets after `ratatui` draws the widgets,
  so the hit test uses the rows on screen.
- `state.rs` maps mouse events to effects from that geometry and the
  open dialog. It uses the same selection, output, and dialog controls
  as the keyboard. Mouse input adds no log messages or secret values.
- `lib.rs` dispatches mouse events and restores the terminal when setup
  fails, when the event loop quits, or when it returns an error.
- `terminal.rs` turns capture on after opening the screen. It
  turns capture off before leaving for a terminal command and keeps it
  off while waiting for Enter and through the self-update restart. It
  turns capture on after the screen returns. Its panic hook turns
  capture off before calling the existing `ratatui` hook.
- `dialogs.rs` adds the wheel, click, and copy controls to help.

## Trade-offs

Capture changes the terminal's normal drag selection. Help and the TUI
page show the terminal's Shift-drag or Option-drag shortcut for copying.
