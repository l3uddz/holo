## MODIFIED Requirements

### Requirement: Action output

The screen SHALL capture output only for agent and agent init, config, stack, env list or unset or path, Docker up or down or config or ls or ps or restart or enable or disable or new, backup ls or verify or schedule show, plugin ls or add or rm, system btrfs status, and update with `--check`. It SHALL show the last 2,000 lines of merged output in order and show the final exit or interrupt status. It SHALL keep stored `holo env` values and resolved Compose configuration out of the output pane.

#### Scenario: Output from a new action

- **WHEN** an action starts in the output pane
- **THEN** the pane clears and shows the new command
- **AND** the screen keeps the first 8 KiB of the latest text on each line, then removes control sequences
- **AND** a carriage return starts the latest text, except when it is part of a line ending
- **AND** End resumes following the latest output

#### Scenario: Compose validation diagnostics

- **WHEN** the user runs validation from the screen and `compose.yml` has an error
- **THEN** the pane shows Compose's message under the validation step and keeps resolved configuration out of the output

#### Scenario: Read-only status and agent commands stay in the output pane

- **WHEN** the user runs `system btrfs status`, `backup schedule show`, `agent`, `agent init`, `docker ps`, or `docker restart` from the command palette
- **THEN** the screen runs the command in the Output pane without leaving the alternate screen
- **AND** no stored `holo env` value appears in the output

### Requirement: Commands in the terminal

The screen SHALL run prompts, editors, env get and set, Docker logs and exec, backup creation, restore, real updates, plugins, and unfamiliar commands with direct terminal access.
Before it starts the command, holo SHALL print the command and its arguments in clear on the terminal.

#### Scenario: Return from a command

- **WHEN** a command runs in the terminal
- **THEN** it receives the normal terminal streams and job control
- **AND** the screen restores terminal settings, shows the result, and waits for Enter before returning and refreshing
- **AND** each line of the result and the prompt to press Enter start at the left edge
- **AND** input queued during the command is discarded

#### Scenario: Finish an update

- **WHEN** an update without `--check` succeeds and the user presses Enter
- **THEN** the new holo binary opens the terminal UI with its own command palette

### Requirement: Confirm destructive commands

The screen SHALL require `y` before running Docker up, down, or restart, stack removal, plugin removal, env unset, backup creation without `--dry-run`, backup upload, backup schedule off, restore without `--dry-run`, or update without `--check`.

#### Scenario: Confirm a command

- **WHEN** the screen asks for confirmation
- **THEN** it shows the command and runs it only after `y`
- **AND** Up and Down scroll a long command
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Upload deletes remote runs

- **WHEN** the user picks `backup upload` in the palette
- **THEN** the screen asks for `y` before it runs, because the upload can delete expired runs on the remote
