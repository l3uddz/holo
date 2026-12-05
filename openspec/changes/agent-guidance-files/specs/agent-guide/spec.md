# Spec Delta

## ADDED Requirements

### Requirement: Branch rule in the overview

The rules in the overview of `holo agent` SHALL say that holo acts only on the registered stack folders that `holo stack ls` shows, so changes go on a branch in that checkout and not in a git worktree. They SHALL say to ask the user before running `holo agent init` when holo suggests it.

#### Scenario: Branch rule

- **WHEN** the user runs `holo agent`
- **THEN** stdout says to make changes on a branch in the checkout that `holo stack ls` shows, not in a git worktree, and to ask the user before `holo agent init`

## MODIFIED Requirements

### Requirement: Commands in the agent texts

Every holo command in the agent texts, including the guidance block that `holo agent init` writes, SHALL parse with the CLI of the same holo and name a built-in command.

#### Scenario: A renamed flag

- **GIVEN** a topic names a flag that holo no longer has
- **WHEN** the tests run
- **THEN** a test fails and names the command

#### Scenario: The guidance block

- **GIVEN** the guidance block names a holo command that does not parse
- **WHEN** the tests run
- **THEN** a test fails and names the command
