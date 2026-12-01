# terminal-ui Specification

## Purpose

Give operators one terminal screen to see registered stacks and their services and run common holo commands.

## Requirements

### Requirement: Terminal session

`holo tui` SHALL require both stdin and stdout to be terminals. It SHALL restore the terminal when the screen closes.

#### Scenario: Piped input or output

- **WHEN** stdin or stdout is not a terminal
- **THEN** `holo tui` exits with code 1 and one error line before touching the terminal or running Docker

#### Scenario: Small terminal

- **WHEN** the window is narrower than 60 columns or shorter than 16 rows
- **THEN** the screen shows only `Terminal too small (need 60x16)`
- **AND** the user can quit or interrupt an action but cannot confirm a hidden prompt

### Requirement: Stack and service overview

The screen SHALL list registered stacks in the order of `holo docker ls`. It SHALL show the selected stack's path and service rows in name order. The overview SHALL read existing files without changing them.

#### Scenario: File and container facts

- **WHEN** a stack has a service directory, a managed template, and a Compose helper with a container
- **THEN** the service row shows whether it is enabled, whether it has `compose.local.yml`, and its template version, update, or edited state
- **AND** the helper has a dim row without an enabled value
- **AND** the route shows its kind and hostname only when the hostname is present

#### Scenario: Disabled or missing stack

- **WHEN** a stack is disabled, missing, or unreadable
- **THEN** the stack is listed and the screen shows its state
- **AND** a disabled stack is dim

#### Scenario: Several containers

- **WHEN** a Compose service has several containers
- **THEN** its row shows the worst state and the container count
- **AND** each stack shows its running and total container counts, or `–` when it has no containers

### Requirement: Refresh

The screen SHALL reload configuration and refresh every three seconds. It SHALL also refresh when the user presses `r` or an action ends. Each refresh SHALL use one host-wide `docker ps -a` filtered by `label=holo.managed=true`.

#### Scenario: Docker unavailable

- **WHEN** Docker fails
- **THEN** the screen still lists facts from files, shows `unknown` for container state and `?` for each stack's container count, and shows `docker unavailable` in the header

#### Scenario: Configuration unavailable

- **WHEN** configuration fails to load during a refresh
- **THEN** the screen keeps the last view and shows the error in the header

#### Scenario: Safe container fields

- **WHEN** a refresh queries Docker
- **THEN** it requests only the stack and Compose service labels, state, status, and the two ingress labels
- **AND** it matches the stack label to the registered directory name and ignores containers outside those directories

### Requirement: Keyboard navigation

The screen SHALL support keyboard movement and focus in the stacks, services, and output panes. It SHALL show key help with `?` and close help with `Esc`.

#### Scenario: Move and focus

- **WHEN** the user presses the vertical arrows or `j` and `k`
- **THEN** the selection moves or the output scrolls in the focused pane
- **AND** `Home`, `End`, `g`, and `G` move to the first or last row
- **AND** the horizontal arrows and `h` and `l` focus stacks or services
- **AND** `Tab` and `Shift-Tab` cycle focus in either direction
- **AND** `PgUp` and `PgDn` scroll output from any pane

### Requirement: Stack actions

The screen SHALL run one action at a time. Space SHALL toggle the selected service directory from the services pane. The keys `c`, `u`, and `d` SHALL run `holo docker config`, `up`, or `down` for the selected stack from either pane. The key `v` SHALL run `holo update --check`.

#### Scenario: Confirm up or down

- **WHEN** the user presses `u` or `d`
- **THEN** the screen shows the exact command and runs it only after `y`
- **AND** `n` or `Esc` cancels and Enter has no effect

#### Scenario: Toggle a service

- **WHEN** the user presses Space on an enabled or disabled service directory
- **THEN** the screen runs `holo docker disable <stack>/<service>` or `holo docker enable <stack>/<service>`, respectively

#### Scenario: Action in progress

- **WHEN** an action is running and the user presses another action key or `q`
- **THEN** a footer hint explains that an action is running
- **AND** Ctrl-C sends SIGINT to the action's process group
- **AND** a second Ctrl-C while the action still runs sends SIGKILL to that group

#### Scenario: Leave the screen

- **WHEN** no action runs and the user presses `q` or Ctrl-C
- **THEN** the screen closes

### Requirement: Action output

The screen SHALL show the last 2,000 lines of the action's merged output in order. It SHALL show the action's final exit or interrupt status. It SHALL show the same output as the command run in a terminal, so it never reads stored `holo env` values or prints resolved Compose configuration.

#### Scenario: Output from a new action

- **WHEN** an action starts
- **THEN** the output pane clears and shows the new command
- **AND** the screen removes control sequences and keeps text after the last carriage return
- **AND** End resumes following the latest output

#### Scenario: Compose validation diagnostics

- **WHEN** the user runs validation from the screen and `compose.yml` has an error
- **THEN** the output pane shows Compose's message under the validation step, as `holo docker config` does in a terminal

### Requirement: Screen styles

The screen SHALL use named ANSI colors, with words or symbols for each state. It SHALL keep focus and selection visible with text styles when `NO_COLOR` is set and nonempty.

#### Scenario: Responsive columns

- **WHEN** the terminal width drops below 100 columns
- **THEN** the template column is hidden
- **AND** below 80 columns, the route column is also hidden
