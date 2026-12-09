# Proposal

## Why

`holo tui` chooses whether a command runs in the Output pane or hands off to the raw terminal using a hand-maintained allow-list (`PANE_COMMANDS`). Because the palette drift test only checks that allow-listed names exist in the CLI—not that every built-in CLI command is classified—newer non-interactive, secret-free commands (`holo system btrfs status`, `holo backup schedule show`, `holo agent`, and `holo agent init`) silently fall back to leaving the TUI for the raw terminal.

There is no GitHub issue for this change.

## What Changes

- Capture output in the `holo tui` Output pane for `holo system btrfs status`, `holo backup schedule show`, `holo agent`, and `holo agent init` instead of handing off to the terminal.
- Require every built-in command in the CLI command tree to have an explicit TUI routing entry (`Pane`, `Terminal`, or `Restart`), checked by the existing `palette_covers_the_cli` test so adding a new CLI command cannot silently drift into the wrong destination.

No CLI command, option, preference (`holo config` key or `HOLO_*` variable), or generated file is added, changed, or removed. Existing stacks deploy the same way. No migration note is needed.

### Non-goals

- Moving interactive or secret-handling commands (`env get`, `env set`, `docker override`, `backup create`, `backup upload`, `backup download`, `restore`) into the Output pane.
- Adding new TUI keybindings, filters, or panes (planned in separate changes).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `terminal-ui`: `Action output` includes `system btrfs status`, `backup schedule show`, `agent`, and `agent init` among the commands captured in the Output pane.

## Impact

- `crates/holo-tui/src/action.rs`: add explicit routing entries for all built-in commands (including `system btrfs status`, `backup schedule show`, `agent`, and `agent init`) and expose classified command paths to `palette.rs`.
- `crates/holo-tui/src/palette.rs`: extend `check_tables` so any unclassified built-in palette entry fails `palette_covers_the_cli` in `crates/holo/src/main.rs`.
- Docs: update `docs/tui.md` if it lists which commands run in the Output pane.
