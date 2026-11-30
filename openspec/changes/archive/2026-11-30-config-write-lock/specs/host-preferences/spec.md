## MODIFIED Requirements

### Requirement: Safe saves

holo SHALL save the config file atomically: it SHALL write a new temporary file next to it, named `.<file name>.<pid>.<n>.tmp`, that it creates so that it never opens an existing file or follows a link, sync it to disk, and rename it over the config file. It SHALL create the file's directory when it is missing. No temporary file SHALL remain after a save, also after a failed one.

#### Scenario: First save

- **GIVEN** no config file and no config directory
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo creates the directory and the file, and the file holds `hostname = "server-1"`

#### Scenario: Config file is a link

- **GIVEN** the config file is a link to another file
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo replaces the link with a regular file that holds the change, and the link's target is unchanged

#### Scenario: Link at the old temporary path

- **GIVEN** `config.toml.tmp` next to the config file is a link to another file
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo saves the config file, and the linked file is unchanged

## ADDED Requirements

### Requirement: Changes run one at a time

Every command that changes the config file or `env.toml` SHALL first take an exclusive lock on the lock file next to the config file. Under the lock, holo SHALL read the file again, apply its change to what it read, save it, and only then release the lock. While another command holds the lock, holo SHALL log at `info` that it waits, with the path of the file it changes, and wait. A change that changes nothing SHALL write no file. Commands that only read SHALL take no lock.

#### Scenario: Concurrent preference changes

- **GIVEN** a config file
- **WHEN** ten `holo config set` commands with ten different keys run at the same time
- **THEN** each succeeds, and the config file holds all ten values

#### Scenario: Waiting for the lock

- **GIVEN** another process holds the lock
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo logs at `info` that it waits for another holo command to finish changing the config file, and saves the change once the lock is free

#### Scenario: Change made after the command started

- **GIVEN** a `holo config set hostname server-1` that has loaded the config file and waits for the lock
- **WHEN** another command saves `timezone = "Europe/London"` and releases the lock
- **THEN** the config file holds both `hostname` and `timezone`

#### Scenario: Nothing to change

- **GIVEN** no config file
- **WHEN** the user runs `holo config unset hostname`
- **THEN** holo says that `hostname` was not set, and creates no config file

#### Scenario: Readers do not wait

- **GIVEN** another process holds the lock
- **WHEN** the user runs `holo config get data_dir`, `holo env list` or `holo stack ls`
- **THEN** the command finishes at once

### Requirement: The lock file

The lock file SHALL be `.<config file name>.lock` in the config file's directory, for example `.config.toml.lock`. holo SHALL create it with mode 0600 when it is missing, SHALL follow no link to it, and SHALL never remove it.

#### Scenario: Lock file

- **WHEN** the user runs `holo config set hostname server-1` for a config file `config.toml`
- **THEN** `.config.toml.lock` exists next to it with mode 0600, and stays after the command

#### Scenario: Lock file is a link

- **GIVEN** `.config.toml.lock` is a link
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo fails with an error that names the lock file, and changes neither the config file nor the link's target
