# Design

## Context

See `proposal.md` for motivation and scope. `crates/holo-tui/src/action.rs` currently lists only `PANE_COMMANDS` and `CONFIRM_COMMANDS`, letting every unlisted command fall through to `Destination::Terminal`. `crates/holo-tui/src/palette.rs::check_tables` checks only that listed names exist in `Catalog`, so newly added built-in commands silently default to `Terminal`.

## Goals / Non-Goals

**Goals:**

- Route `system btrfs status`, `backup schedule show`, `agent`, and `agent init` to `Destination::Pane`.
- Make `palette::check` fail whenever a built-in CLI command is missing from the TUI routing table.
- Keep `Action::builtin` defaulting to `Destination::Terminal` at runtime for any unknown future command string as defense in depth (preserving the existing `"future command"` unit test behavior and ensuring unknown commands never accidentally leak into the Output pane).
- Keep every production function at cognitive complexity below 10 with zero panics.

**Non-Goals:**

- Coupling CLI clap definitions in `crates/holo` to TUI concepts. Keeping routing policy in `holo-tui/src/action.rs` and enforcing completeness in `palette_covers_the_cli` preserves clean crate boundaries.

## Decisions

### 1. Explicit `TERMINAL_COMMANDS` alongside `PANE_COMMANDS`

In `crates/holo-tui/src/action.rs`:
- Add `"agent"`, `"agent init"`, `"backup schedule show"`, and `"system btrfs status"` to `PANE_COMMANDS`.
- Add `TERMINAL_COMMANDS` listing every built-in command intentionally handed off to the terminal (`"env get"`, `"env set"`, `"docker override"`, `"backup create"`, `"backup upload"`, `"backup download"`, `"backup schedule daily"`, `"backup schedule weekly"`, `"backup schedule off"`, `"restore"`).
- Expose `action::routed_paths()` yielding `PANE_COMMANDS`, `TERMINAL_COMMANDS`, and `[UPDATE]`, plus a duplicate check ensuring no path appears in both `PANE_COMMANDS` and `TERMINAL_COMMANDS`.
- In `crates/holo-tui/src/palette.rs::check_tables`:
  - Check that every path in `action::command_paths()` and `action::routed_paths()` exists in `catalog.entries`.
  - Check that every non-plugin entry in `catalog.entries` appears in `action::routed_paths()`, reporting `"Unclassified command: <path>"` if any built-in command is missing.

*Alternative considered:* Storing TUI destination metadata inside clap `Command` attributes across every crate. Rejected because `holo-docker`, `holo-backup`, `holo-config`, and `holo-system` should not know about `holo-tui`; an exhaustive check in `palette::check` gives the same compile/test-time guarantee without polluting command crates.

### 2. Secret handling

None of the four newly pane-captured commands print secret values: `holo agent` prints only stored `holo env` variable names (never values), `holo agent init` writes only static guidance blocks, `holo backup schedule show` reads systemd timer properties, and `holo system btrfs status` reads `/sys/fs/btrfs` and mountinfo. Commands that read or prompt for secrets (`env get`, `env set`, `docker override`) remain explicitly in `TERMINAL_COMMANDS`.

## Risks / Trade-offs

- [Risk] Every future built-in CLI command will fail `palette_covers_the_cli` until classified in `action.rs`. → Mitigation: That is the intended safety net; the error message names the exact unclassified command path so adding it takes one line.
