## Why

Hosts with many stacks, services, or backup runs require repeated arrow navigation in `holo tui` to locate a target, and inspecting or removing a local backup run (`holo backup show` / `holo backup rm`) currently requires opening the command palette instead of acting directly from the Backups pane.

## What Changes

- Add `/` incremental filtering to the Stacks, Services, and Backups panes in `holo tui` with live text entry, `Enter` to apply, `Esc`/`Ctrl-C` to clear, visible filter indicators, empty-match messages, and full selection/mouse/refresh alignment.
- Add backup run details (`i` / "Details" → `holo backup show <run>`) and local backup run removal (`x` / "Remove local" → `holo backup rm <run>` with `y` confirmation) to the Backups pane shortcuts and run action menu.
- Update the help overlay, footer hints, `docs/tui.md`, and `openspec/specs/terminal-ui/spec.md`.

## Capabilities

### Modified Capabilities

- `terminal-ui`: Add incremental `/` pane filtering across Stacks, Services, and Backups panes, plus `i` (Details) and `x` (Remove local) backup run actions in the Backups view.

## Impact

- `crates/holo-tui/src/state.rs`, `backups.rs`, `menu.rs`, `screen.rs`, `dialogs.rs`, `lib.rs`
- `docs/tui.md`, `openspec/specs/terminal-ui/spec.md`
