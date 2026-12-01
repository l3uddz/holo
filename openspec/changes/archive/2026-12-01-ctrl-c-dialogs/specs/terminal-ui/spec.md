## MODIFIED Requirements

### Requirement: Terminal session

`holo tui` SHALL require both stdin and stdout to be terminals. It SHALL restore the terminal when the screen closes.

#### Scenario: Piped input or output

- **WHEN** stdin or stdout is not a terminal
- **THEN** `holo tui` exits with code 1 and one error line before touching the terminal or running Docker

#### Scenario: Small terminal

- **WHEN** the window is narrower than 60 columns or shorter than 16 rows
- **THEN** the screen shows only `Terminal too small (need 60x16)`
- **AND** the user can quit or interrupt an action from the main screen
- **AND** Esc or Ctrl-C can dismiss a hidden dialog
- **AND** the user cannot confirm a hidden prompt

### Requirement: Keyboard navigation

The screen SHALL support keyboard movement and focus in the stacks, services, and output panes. It SHALL show keys and the holo version with `?`. A Ctrl-C press SHALL dismiss the current dialog as Esc does. Ctrl-C releases and repeats SHALL have no effect.

#### Scenario: Move and focus

- **WHEN** the user presses the vertical arrows or `j` and `k`
- **THEN** the selection moves or the output scrolls in the focused pane
- **AND** Home, End, `g`, and `G` move to the first or last row
- **AND** the horizontal arrows and `h` and `l` focus stacks or services
- **AND** Tab and Shift-Tab cycle focus in either direction
- **AND** PgUp and PgDn scroll output from any pane

#### Scenario: Enter text in a dialog

- **WHEN** the palette or form is open
- **THEN** printable keys act as text inputs, subject to the focused control's keys

#### Scenario: Dismiss a dialog

- **WHEN** the user presses Ctrl-C in the palette, a form, a confirmation, or help
- **THEN** the screen stays open and dismisses the current dialog
- **AND** a form returns to the palette and a confirmation cancels the command
- **AND** any running action continues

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
- **AND** a second Ctrl-C with no dialog open while the action still runs sends SIGKILL to that group

#### Scenario: Leave the screen

- **WHEN** no action runs
- **AND** the user presses `q` outside text entry or Ctrl-C with no dialog open
- **THEN** the screen closes
