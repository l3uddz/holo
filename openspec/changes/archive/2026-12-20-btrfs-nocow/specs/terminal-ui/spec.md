# Spec Delta: terminal-ui

## MODIFIED Requirements

### Requirement: Confirm destructive commands

The screen SHALL require `y` before running Docker up, down, or restart, stack removal, plugin removal, env unset, backup creation without `--dry-run`, backup rm, backup upload, backup schedule off, restore without `--dry-run`, `system btrfs nocow` without `--dry-run`, or update without `--check`.

#### Scenario: Confirm a command

- **WHEN** the screen asks for confirmation
- **THEN** it shows the command and runs it only after `y`
- **AND** Up and Down scroll a long command
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Upload deletes remote runs

- **WHEN** the user picks `backup upload` in the palette
- **THEN** the screen asks for `y` before it runs, because the upload can delete expired runs on the remote

#### Scenario: Dry-run btrfs nocow skips confirmation

- **WHEN** the user submits `system btrfs nocow` with `--dry-run`
- **THEN** the screen hands off to the terminal without asking for `y`
- **AND** submitting `system btrfs nocow` without `--dry-run` asks for `y` first

## ADDED Requirements

### Requirement: Run system btrfs nocow in the terminal

The screen SHALL run `system btrfs nocow` with direct terminal access (matching `backup create` and `restore`) so progress output and interruption handling work directly on the terminal.

#### Scenario: Terminal hand-off for system btrfs nocow

- **WHEN** the user runs `system btrfs nocow` from the command palette
- **THEN** holo hands off the terminal, prints the command before running it, restores the terminal on exit, and waits for Enter before refreshing
