# Spec Delta

## ADDED Requirements

### Requirement: Single-line backup summary errors

The Backups summary `Remote` and `Schedule` lines SHALL collapse multi-line error messages and sanitize control characters onto a single line so errors cannot wrap or corrupt the summary header.

#### Scenario: Multi-line schedule or remote error stays on one line

- **GIVEN** the schedule check or remote list returns a multi-line error message
- **WHEN** the Backups summary renders
- **THEN** the error appears sanitized on one line without line breaks

## MODIFIED Requirements

### Requirement: Refresh

The screen SHALL reload configuration and refresh every three seconds. It SHALL also refresh when the user presses `r` or an action ends. Each refresh SHALL use one host-wide `docker ps -a` filtered by `label=holo.managed=true`. While another command holds the terminal, at most one refresh SHALL wait, and no further refresh SHALL run. When the TUI exits or restarts, holo SHALL stop any running background refresh or backup-probe subprocess.

#### Scenario: Docker unavailable

- **WHEN** Docker fails
- **THEN** the screen still lists facts from files, shows `unknown` for container state and `?` for each stack's container count, and shows `docker unavailable` in the header

#### Scenario: Configuration unavailable

- **WHEN** configuration fails to load during a refresh
- **THEN** the screen keeps the last view and shows the error in the header

#### Scenario: Safe container fields

- **WHEN** a refresh queries Docker
- **THEN** it requests only the stack and Compose service labels, state, status, the holo ingress kind and hostname, and the `dockflare.enable` and `dockflare.hostname` labels
- **AND** it matches the stack label to the registered directory name and ignores containers outside those directories

#### Scenario: Long command in the terminal

- **GIVEN** the user started `holo backup create` from the screen, and the terminal waits for Enter
- **WHEN** a minute passes
- **THEN** no more than two refreshes have run since the command started

#### Scenario: TUI exits while a background probe is running

- **GIVEN** a background `docker ps` or `rclone lsjson` probe is still running
- **WHEN** the user quits `holo tui` or restarts after an update
- **THEN** holo terminates and reaps the background probe without leaving it orphaned

### Requirement: Stack actions

The screen SHALL run one action at a time. Space SHALL toggle the selected service directory from the services pane. The keys `c`, `u`, and `d` SHALL run `holo docker config`, `up`, or `down` for the selected stack from either pane. The key `v` SHALL run `holo update --check`. A third Ctrl-C on a still-running Docker deployment action SHALL send SIGKILL to its process group.

#### Scenario: Confirm up or down

- **WHEN** the user presses `u` or `d`
- **THEN** the screen shows the exact command and runs it only after `y`
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Toggle a service

- **WHEN** the user presses Space on an enabled or disabled service directory
- **THEN** the screen runs `holo docker disable <stack>/<service>` or `holo docker enable <stack>/<service>`, respectively

#### Scenario: Action in progress

- **WHEN** an action is running and the user presses another action key or `q`
- **THEN** a footer hint explains that an action is running

#### Scenario: Interrupt an action from the main screen

- **WHEN** an action is running and the user presses Ctrl-C with no dialog open
- **THEN** the screen sends SIGINT to the action's process group
- **AND** a second Ctrl-C with no dialog open while the action still runs sends SIGTERM for `holo docker up`, `down`, `config`, or `restart` (or SIGKILL for other actions)
- **AND** a third Ctrl-C while a Docker deployment action still ignores SIGTERM sends SIGKILL to its process group

#### Scenario: A deployment exits while another process holds its output pipe

- **WHEN** `holo docker up`, `down`, `config` or `restart` exits while another process keeps its output pipe open
- **THEN** the pane shows the final status once it reads the available output
- **AND** if output keeps coming, Ctrl-C stops reading and shows the final status

#### Scenario: Leave the screen

- **WHEN** no action runs
- **AND** the user presses `q` outside text entry or Ctrl-C with no dialog open
- **THEN** the screen closes

#### Scenario: Interrupt a slow restart twice

- **GIVEN** a restart runs in the Output pane and the Docker client ignores the first interrupt
- **WHEN** the user presses Ctrl-C a second time
- **THEN** holo stops the Docker client and the pane finishes without waiting for the restart timeout

### Requirement: Command palette

The screen SHALL open a command palette with `:` while idle. It SHALL list every visible leaf command except `help` and `tui`, and every group that also runs with arguments of its own, such as `holo agent`, with its full command path and summary, plus a plugin entry. `Ctrl-U` SHALL clear the palette filter, and unhandled keys SHALL leave the selected item unchanged.

#### Scenario: Find a command

- **WHEN** the user types in the palette
- **THEN** it shows paths that contain the typed text, and paths that hold its letters in order from the start of a word, ignoring case and spaces in the query
- **AND** in a letters-in-order match, each later letter comes later in the same word or starts a later word
- **AND** it lists the best matches first: the whole path, a whole word of the path, the start of the path, the start of a word, any part, then the characters in order
- **AND** equal matches, and all entries while the query is empty, keep the order of the CLI
- **AND** Up and Down move the selection, `Ctrl-U` clears the filter, unhandled keys keep the current selection, Enter opens the form, and Esc closes the palette

#### Scenario: Run a plugin

- **WHEN** the user enters a plugin name and optional arguments
- **THEN** the name must use only letters, digits, hyphens and underscores, cannot start with a hyphen, and cannot name a built-in command
- **AND** arguments split on whitespace

#### Scenario: Letters from the start of words

- **WHEN** the user types `dup` in the palette
- **THEN** it shows `docker up`
- **WHEN** the user types `up` in the palette
- **THEN** it does not show `run a plugin`, whose `u` is inside `run`

#### Scenario: A group with arguments of its own

- **WHEN** the user types `agent` in the palette
- **THEN** it shows both `agent`, whose form has the topics, and `agent init`

### Requirement: Commands in the terminal

The screen SHALL run prompts, editors, env get/set, Docker logs/exec, backup create, restore, real updates, plugins, and unknown commands with direct terminal access. Before starting, holo SHALL print the command and arguments (showing `docker exec` command args as `<command>`). While handed off, background panics SHALL NOT alter terminal mode. After `holo update`, holo SHALL restart into `holo tui` whenever it succeeds or whenever the `holo` binary changed on disk even if a later step failed.

#### Scenario: Return from a command

- **WHEN** a command runs in the terminal
- **THEN** it receives the normal terminal streams and job control
- **AND** the screen restores terminal settings, shows the result, and waits for Enter before returning and refreshing
- **AND** each line of the result and the prompt to press Enter start at the left edge
- **AND** input queued during the command is discarded

#### Scenario: Finish an update

- **WHEN** an update without `--check` succeeds and the user presses Enter
- **THEN** the new holo binary opens the terminal UI with its own command palette

#### Scenario: Finish a partial self-update

- **WHEN** an update without `--check` replaces the `holo` binary on disk, a later plugin or template step exits non-zero, and the user presses Enter
- **THEN** the new holo binary opens the terminal UI with its own command palette

### Requirement: End a lost terminal session

While `holo tui` shows the screen or waits for Enter, it SHALL exit nonzero within about one second on SIGHUP, SIGTERM, external SIGINT/SIGQUIT (keeping inherited ignores), EOF/EIO on input, or a write error. It SHALL stop any Output pane process group and restore terminal settings, cursor, mouse capture, and alternate screen. The error SHALL be `terminal session ended` on SIGHUP/EOF/EIO/write error, `received SIGTERM` on SIGTERM alone, and name the signal on external SIGINT/SIGQUIT alone.

#### Scenario: Terminal closes

- **WHEN** the terminal closes on the main screen, in a dialog, while an Output pane command runs, or while holo waits for Enter after a command uses the terminal
- **THEN** holo exits with an error without waiting for input or a screen change
- **AND** if a pane command runs, holo stops its process group even if it ignores SIGINT

#### Scenario: SIGTERM with the terminal open

- **WHEN** the TUI receives SIGTERM while the terminal remains open
- **THEN** holo restores the terminal and exits with the error `received SIGTERM`
- **AND** if a pane command runs, holo stops its process group

#### Scenario: External SIGINT with the terminal open

- **WHEN** `holo tui` receives SIGINT or SIGQUIT directly from another process while the screen is open
- **THEN** holo restores terminal settings, stops any running Output pane process group, and exits with a nonzero status

#### Scenario: Terminal lost during restart

- **WHEN** holo loses the terminal or receives SIGTERM during a restart in the Output pane
- **THEN** holo stops the Docker client as well as the pane command
