## MODIFIED Requirements

### Requirement: Action output

The screen SHALL capture output only for `agent`, `agent init`, `config`, `stack`, `env` (`list`/`unset`/`path`), `docker` (`up`/`down`/`config`/`ls`/`ps`/`restart`/`enable`/`disable`/`new`), `backup` (`ls`/`show`/`rm`/`verify`/`schedule show`), `plugin`, `system btrfs status`, and `update --check`. It SHALL show the last 2,000 lines of merged output in order and final status, keeping `holo env` values and resolved Compose config out of the pane.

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

- **WHEN** the user runs `system btrfs status`, `backup schedule show`, `backup show`, `agent`, `agent init`, `docker ps`, or `docker restart` from the command palette
- **THEN** the screen runs the command in the Output pane without leaving the alternate screen
- **AND** no stored `holo env` value appears in the output

### Requirement: Confirm destructive commands

The screen SHALL require `y` before running Docker up, down, or restart, stack removal, plugin removal, env unset, backup creation without `--dry-run`, backup rm, backup upload, backup schedule off, restore without `--dry-run`, or update without `--check`.

#### Scenario: Confirm a command

- **WHEN** the screen asks for confirmation
- **THEN** it shows the command and runs it only after `y`
- **AND** Up and Down scroll a long command
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Upload deletes remote runs

- **WHEN** the user picks `backup upload` in the palette
- **THEN** the screen asks for `y` before it runs, because the upload can delete expired runs on the remote
