## ADDED Requirements

### Requirement: Command palette

The screen SHALL open a command palette with `:` while idle. It SHALL list every visible leaf command except `help` and `tui`, with its full command path and summary, plus a plugin entry.

#### Scenario: Find a command

- **WHEN** the user types in the palette
- **THEN** it shows paths that contain those characters in order, ignoring case
- **AND** Up and Down move the selection, Enter opens the form, and Esc closes the palette

#### Scenario: Run a plugin

- **WHEN** the user enters a plugin name and optional arguments
- **THEN** the name must use only letters, digits, hyphens and underscores, cannot start with a hyphen, and cannot name a built-in command
- **AND** arguments split on whitespace

### Requirement: Argument forms

The screen SHALL show a command's usage, editable fields, focused help, and a preview. It SHALL omit hidden arguments, help and version actions, the env set value, and override edit arguments.

#### Scenario: Edit arguments

- **WHEN** the user opens a form
- **THEN** positionals appear first, and the global verbosity and quiet counters appear last
- **AND** empty fields show their defaults, if any, while required empty fields block submission
- **AND** Up, Down, Tab and Shift-Tab move focus, Space flips a toggle, Left and Right change a choice or counter, and Ctrl-U clears text

#### Scenario: Fill from selection

- **WHEN** the user opens a form that targets the selected stack or the focused service directory
- **THEN** the form fills the stack name, stack name followed by a slash for a new service, or the qualified service address, as applicable
- **AND** backup and restore open without a prefilled target

#### Scenario: Submit arguments

- **WHEN** the user submits a complete form
- **THEN** the screen passes argument words directly to holo, with options before positionals
- **AND** text for a single value stays in one word, repeated values split on whitespace, and a hyphen-leading positional places `--` before the positionals

### Requirement: Commands in the terminal

The screen SHALL run prompts, editors, env get and set, backup creation, restore, real updates, plugins, and unfamiliar commands with direct terminal access.

#### Scenario: Return from a command

- **WHEN** a command runs in the terminal
- **THEN** it receives the normal terminal streams and job control
- **AND** the screen restores terminal settings, shows the result, and waits for Enter before returning and refreshing
- **AND** input queued during the command is discarded

#### Scenario: Finish an update

- **WHEN** an update without `--check` succeeds and the user presses Enter
- **THEN** the new holo binary opens the terminal UI with its own command palette

### Requirement: Confirm destructive commands

The screen SHALL require `y` before running Docker up or down, stack removal, plugin removal, env unset, backup creation without `--dry-run`, restore without `--dry-run`, or update without `--check`.

#### Scenario: Confirm a command

- **WHEN** the screen asks for confirmation
- **THEN** it shows the command and runs it only after `y`
- **AND** Up and Down scroll a long command
- **AND** `n` or Esc cancels and Enter has no effect

## MODIFIED Requirements

### Requirement: Keyboard navigation

The screen SHALL support keyboard movement and focus in the stacks, services, and output panes. It SHALL show keys and the holo version with `?` and close help with Esc.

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
- **AND** Ctrl-C quits

### Requirement: Action output

The screen SHALL capture output only for config, stack, env list or unset or path, Docker up or down or config or ls or enable or disable or new, backup ls or verify, plugin ls or add or rm, and update with `--check`. It SHALL show the last 2,000 lines of merged output in order and show the final exit or interrupt status. It SHALL show the same output as the command run in a terminal, so it never reads stored `holo env` values or prints resolved Compose configuration.

#### Scenario: Output from a new action

- **WHEN** an action starts in the output pane
- **THEN** the pane clears and shows the new command
- **AND** the screen removes control sequences and keeps text after the last carriage return
- **AND** End resumes following the latest output

#### Scenario: Compose validation diagnostics

- **WHEN** the user runs validation from the screen and `compose.yml` has an error
- **THEN** the pane shows Compose's message under the validation step and keeps resolved configuration out of the output
