# Spec Delta

## ADDED Requirements

### Requirement: Check guidance blocks

In `holo update --check`, after the template rows, each `AGENTS.md` of a guidance folder that has a guidance block SHALL have a row: the path of the file, `guidance <version>`, and then `-> <version>` or `up to date`. A file that holo could not check SHALL be `<path>  failed`, and `--check` SHALL then exit with 1. `--check` SHALL change no file.

#### Scenario: Older block in a check

- **GIVEN** a guidance folder `/srv/stacks` whose `AGENTS.md` has a block at version 0
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has the row `/srv/stacks/AGENTS.md  guidance 0  -> <current version>`, in aligned columns, no file changes, and holo exits with 0

#### Scenario: File without a block in a check

- **GIVEN** a guidance folder whose `AGENTS.md` has no block
- **WHEN** the user runs `holo update --check`
- **THEN** stdout has no row for it
