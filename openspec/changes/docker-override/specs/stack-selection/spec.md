## MODIFIED Requirements

### Requirement: Single-stack commands

`enable`, `disable`, `new`, and `override` SHALL reject `--all` before they open any stack, because they change the files of one stack.

#### Scenario: Change with --all

- **WHEN** the user runs `holo docker --all disable plex`
- **THEN** holo fails with an error that the command changes one stack and says to use `--stack <name>` or `--dir`

#### Scenario: Override with --all

- **WHEN** the user runs `holo docker --all override web --label a=b`
- **THEN** holo fails with the same error, and writes no file
