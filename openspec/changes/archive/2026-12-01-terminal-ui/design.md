# Design

## Packaging

The binary in `crates/holo` dispatches `tui` to `holo-tui`. The new crate uses `ratatui` with its Crossterm backend. The workspace allows the Zlib license for a dependency of `ratatui`.

## Read path

The `holo-docker::overview` module reads the stack registry, service directories, and managed templates. It uses the same order as `holo docker ls`. It never resolves or writes Compose files.

Each refresh runs one `docker ps` through `exec::Cmd::output` with the configuration exports. The command reads six fields. It reads the stack and Compose service labels, the state, the status, and the two ingress labels. The overview joins the stack label to the name of each stack directory. The service label identifies the row. A Compose service without a directory gets a helper row.

The `refresh` module in `holo-tui` reloads the configuration and sends a view to the UI thread. It waits three seconds or until the UI requests a refresh. Both threads suppress tracing while they work on the screen. Configuration errors appear in the header. The UI keeps the last view when a refresh fails.

## Screen and input

The `state` module owns the selection, focus, and action state. A pure function maps key events to state changes and effects. The `screen` module draws the header, stack list, service table, output, and footer. It also draws the prompt and help. The `theme` module defines the ANSI styles and the plain styles.

The UI checks stdin and stdout before opening the screen. It restores the terminal when it closes. Tests use the `ratatui` in-memory backend and do not need a terminal or Docker.

## Actions and output

The `action` module builds the command argument list. The `runner` module starts the current holo binary directly with no stdin. The action runs in its own process group. Ctrl-C uses rustix to send SIGINT to that group.

The runner merges stdout and stderr in one pipe. A reader thread sends lines to the screen. The screen keeps 2,000 lines, removes terminal escapes, and styles each log mark using `holo-log`. At exit it shows the result and requests a refresh.

The actions use the normal holo log level. The UI never queries stored environment values or asks Docker to print the Compose environment. Validation keeps its resolved Compose output hidden. The output pane also omits indented validation diagnostics because Compose can quote resolved values in an error. The Docker poll discards stderr and reads only fixed fields.

## Layout at the minimum height

At 16 or 17 rows there is room for the header, footer, and eight rows for the stack and service panes. The output pane uses the remaining six or seven rows. Both panes get at least eight rows from 18 rows onward. Below the minimum size, quit and interrupt still work. The screen ignores keys for actions and overlays while it cannot show them.

## Migration

Existing stacks need no migration. The same CLI commands perform each action.
