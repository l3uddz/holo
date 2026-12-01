# Spec Delta

## MODIFIED Requirements

### Requirement: Confirm destructive commands

The screen SHALL require `y` before running Docker up or down, stack removal, plugin removal, env unset, backup creation without `--dry-run`, backup upload, backup schedule off, restore without `--dry-run`, or update without `--check`.

#### Scenario: Confirm a command

- **WHEN** the screen asks for confirmation
- **THEN** it shows the command and runs it only after `y`
- **AND** Up and Down scroll a long command
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Upload deletes remote runs

- **WHEN** the user picks `backup upload` in the palette
- **THEN** the screen asks for `y` before it runs, because the upload can delete expired runs on the remote
