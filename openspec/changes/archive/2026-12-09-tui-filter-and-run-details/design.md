## Context

`holo tui` renders either the Stacks + Services view or the Backups view above the Output pane. Both `holo backup show` and `holo backup rm` are already routed in `crates/holo-tui/src/action.rs` (`Destination::Pane`, with confirmation required for `backup rm`), but the Backups view shortcuts and context menu do not expose them yet, and none of the three list panes support incremental filtering.

## Goals / Non-Goals

- **Goals**:
  - Provide a single, consistent `/` incremental filter across the Stacks, Services, and Backups panes with zero index-mapping bugs across keyboard navigation, mouse clicks, context menus, and background refreshes.
  - Expose `i` (`holo backup show <run>`) and `x` (`holo backup rm <run>`) in Backups shortcuts and `Menu::for_run`, reusing the existing `read_local` gate for `show` and a new `remove_local` gate for any local run (including `.partial` and unreadable runs).
  - Keep the existing 60×16 minimum terminal size, help dialog height (16 rows), and cursor visibility rules intact.
- **Non-Goals**:
  - Filtering the Output pane log buffer (out of scope).
  - Regex or fuzzy ranking for pane filters (case-insensitive substring matching is predictable and fast).
  - Dedicated modal dialog for `backup show` output (running `holo backup show <run>` in the Output pane reuses the single source of truth, respects stored-env masking, and allows scrolling/copying).

## Decisions

1. **Single active `PaneFilter` on `App`**:
   - `PaneFilter { pane: Pane, query: String, editing: bool }` targets one of `Pane::Stacks`, `Pane::Services`, or `Pane::Backups`.
   - Pressing `/` on any of those panes starts (or resumes) editing that pane's filter; pressing `/` on `Pane::Output` is ignored.
   - While `editing == true`, printable characters (including `q`) edit `query`, `Ctrl-U` clears `query`, `↑`/`↓`/`Home`/`End` move selection inside the filtered pane, `Enter` applies the filter (dropping it if empty) and returns to normal navigation, and `Esc`/`Ctrl-C` clears the filter while retaining the selected item's identity.
   - While applied (`editing == false`), `Esc` clears the filter, `b` (view toggle) clears the filter, and changing the selected stack clears a `Pane::Services` filter.
2. **Filtered view helpers as the single source of truth**:
   - `App::visible_stacks()`, `App::visible_services()`, and `App::visible_backups()` filter rows using case-insensitive substring matching:
     - Stacks: `stack.name`.
     - Services: `row.name`, route hostname/kind, and template name.
     - Backups: `row.name`, `row.state`, and `row.place.label()`.
   - Selection state (`app.stacks`, `app.services`, `app.backups.selection`) always indexes into the corresponding visible slice. Rendering (`screen.rs`), keyboard navigation, mouse click/scroll/right-click, menus, form prefill, and refreshes (`apply_refresh`, `poll_remote`) all read through these helpers, preventing index mismatches.
3. **Backup run details & local removal**:
   - `RunRow::remove_local: Result<(), &'static str>` is `Ok(())` for any run in `backup_dir` (`Local` or `Both`, including `Incomplete`/`.partial` and `Unreadable` runs) and `Err(...)` for remote-only runs or when `backup_dir` could not be checked.
   - `RunAction::Show` (`backup show <run>`, key `i`, menu `"Details"`) uses `row.read_local?` and runs in `Destination::Pane` without confirmation.
   - `RunAction::Remove` (`backup rm <run>`, key `x`, menu `"Remove local"`) uses `row.remove_local?` and runs in `Destination::Pane` with `y` confirmation.
4. **Filter UI & cursor placement**:
   - A filtered pane shows `[/<query>]` in its border title (and a dimmed `No matching stacks|services|runs` message when zero rows match).
   - While `filter.editing == true`, the footer renders the live `/<query>` input using `dialogs::input_line` and places the terminal cursor at the end of the text; outside editing, the cursor remains hidden.
   - `draw_help` stays within its existing 16-row height so 60×16 terminals never overflow.
