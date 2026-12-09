# Tasks

## 1. Classify read-only commands and enforce exhaustive routing (`fix(tui): route status and agent commands to the output pane`)

- [x] 1.1 Update `crates/holo-tui/src/action.rs` to add `"agent"`, `"agent init"`, `"backup schedule show"`, and `"system btrfs status"` to `PANE_COMMANDS`, add `TERMINAL_COMMANDS`, expose `routed_paths()` (plus overlap check), and update `routes_commands_and_confirms_only_when_required` unit tests.
- [x] 1.2 Update `crates/holo-tui/src/palette.rs::check_tables` to verify that every non-plugin built-in entry in `catalog.entries` is classified in `action::routed_paths()` with no duplicates, and add unit tests covering an unclassified command and a duplicate entry.
- [x] 1.3 Verify `palette_covers_the_cli` in `crates/holo/src/main.rs` passes against the real CLI tree.

## 2. Docs and verification (`docs(tui): list status and agent commands in output pane routing`)

- [x] 2.1 Check `docs/tui.md` and update any list of commands captured in the Output pane to include `system btrfs status`, `backup schedule show`, `agent`, and `agent init`.
- [x] 2.2 Sync the delta spec into `openspec/specs/terminal-ui/spec.md` and run `openspec validate --all --strict`.
- [x] 2.3 Run `mise run ci`.
