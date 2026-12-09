## ADDED Requirements

### Requirement: Per-stack deployment lock

Before writing generated files or running `docker` for stack `<name>`, `holo docker up`, `down`, and `config` SHALL take an exclusive non-blocking lock for `<name>`, and release it when that stack finishes. When another holo command holds that lock, holo SHALL fail immediately, name `<name>`, write no file, and run no `docker` command for that stack. Multi-stack commands SHALL lock one stack at a time. `holo docker ls`, `holo tui` refreshes, and backup resolution SHALL take no stack lock.

#### Scenario: Another command holds the stack lock

- **GIVEN** another process holds the exclusive lock on `<config_dir>/locks/stack-apps.lock`
- **WHEN** the user runs `holo docker up apps`, `holo docker down apps`, or `holo docker config apps`
- **THEN** holo exits with code 1 and reports `another holo command is already running on stack \`apps\`; try again when it ends`
- **AND** holo writes no generated file in `apps` and runs no `docker` command for `apps`

#### Scenario: Different stacks do not block each other

- **GIVEN** another process holds the exclusive lock on `<config_dir>/locks/stack-media.lock`
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo acquires `locks/stack-apps.lock`, validates `apps`, and exits with code 0

### Requirement: Stack lock file

The stack lock file SHALL be `locks/stack-<name>.lock` in the configuration file's directory. holo SHALL create `locks` with mode `0700` and the lock file with mode `0600` when missing, SHALL follow no symbolic link at the lock file, and SHALL never remove the lock file. holo SHALL write no lock file inside the stack's directory.

#### Scenario: Lock file is private and outside the stack

- **WHEN** the user runs `holo docker config apps`
- **THEN** `<config_dir>/locks/stack-apps.lock` exists as a regular file with mode `0600`
- **AND** no lock file is created inside the `apps` stack directory

#### Scenario: Lock file is a symbolic link

- **GIVEN** `<config_dir>/locks/stack-apps.lock` is a symbolic link
- **WHEN** the user runs `holo docker config apps`
- **THEN** holo fails without following the link and runs no `docker` command for `apps`
