# Spec Delta

## MODIFIED Requirements

### Requirement: Stack actions

The screen SHALL run one action at a time. Space SHALL toggle the selected service directory from the services pane. The keys `c`, `u`, and `d` SHALL run `holo docker config`, `up`, or `down` for the selected stack from either pane. The key `v` SHALL run `holo update --check`.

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
- **AND** a second Ctrl-C with no dialog open while the action still runs stops the action at once
- **AND** for `holo docker up`, `down`, `config` or `restart`, the screen sends SIGTERM so that the action can stop its Docker command before it exits
- **AND** for other actions the screen sends SIGKILL to the action's process group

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

### Requirement: End a lost terminal session

While `holo tui` shows the screen or waits for Enter, it SHALL exit with a nonzero status within about one second on SIGHUP, SIGTERM, EOF or EIO on terminal input, or a failed terminal write. It SHALL stop any running Output pane process group and attempt to restore terminal settings, cursor, mouse capture, and the alternate screen. The error SHALL be `terminal session ended` on SIGHUP, EOF, EIO or a failed terminal write, and `received SIGTERM` when SIGTERM arrived without any of these.

#### Scenario: Terminal closes

- **WHEN** the terminal closes on the main screen, in a dialog, while an Output pane command runs, or while holo waits for Enter after a command uses the terminal
- **THEN** holo exits with an error without waiting for input or a screen change
- **AND** if a pane command runs, holo stops its process group even if it ignores SIGINT

#### Scenario: SIGTERM with the terminal open

- **WHEN** the TUI receives SIGTERM while the terminal remains open
- **THEN** holo restores the terminal and exits with the error `received SIGTERM`
- **AND** if a pane command runs, holo stops its process group

#### Scenario: Terminal lost during restart

- **WHEN** holo loses the terminal or receives SIGTERM during a restart in the Output pane
- **THEN** holo stops the Docker client as well as the pane command
