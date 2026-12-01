# Design

## Context

The existing screen runs shortcuts as child processes and reads their output. The binary already owns the clap definitions and dispatches plugins.

## Goals / Non-Goals

**Goals**

- Build a palette of visible leaf commands with forms for their arguments.
- Preserve the shortcuts and show confirmation for the commands that require it.
- Give interactive commands the terminal and keep secret values out of the screen.

**Non-goals**

- Mouse controls, history, value completion, concurrent commands, and plugin-specific forms.
- Override edit flags or repeated arguments that contain spaces.

## Decisions

- The binary builds the clap tree and gives it to `holo-tui`. The palette reads command paths, help, usage, and version from this tree. A test in the binary checks coverage of leaves, fields, and command policy tables.
- The form module maps arguments to toggles, counters, choices, and text. It builds argument words directly, with options before positionals. Empty fields leave defaults to clap. Prefill uses the selected stack or a focused service directory where the argument targets that selection.
- The action module decides which commands run in the output pane and which confirm. Shortcuts use the same action policy as the palette. The plugin name must follow the CLI's rules and cannot match a built-in command.
- The terminal module restores the cursor and terminal settings before starting the child with inherited streams. It saves the settings and restores them after the child exits. A shared signal flag lets SIGINT and SIGQUIT reach the child while holo waits. The module discards pending input, waits for Enter, and restores the screen. After a successful update it starts the new holo binary in place of the TUI process.
- The form omits the env value and the override edit fields. The CLI reads the env value at its hidden prompt or opens the override in the editor. Env get writes directly to the terminal. The pane captures output only for known commands that can run without exposing these values.

## Risks / Trade-offs

New commands run in the terminal unless they join the pane allow-list. Backup creation also uses the terminal so repeated interrupts do not trigger the pane runner's forced stop during container recovery. Job control and terminal echo need manual verification.
