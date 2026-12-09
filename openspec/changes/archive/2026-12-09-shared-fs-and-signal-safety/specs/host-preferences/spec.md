## MODIFIED Requirements

### Requirement: Safe saves

holo SHALL save the config file atomically: it SHALL write a new temporary file next to it, named `.<file name>.<pid>.<n>.tmp`, that it creates so that it never opens an existing file or follows a link, sync it to disk, rename it over the config file, and sync the file's directory to disk. It SHALL create the file's directory when it is missing. No temporary file SHALL remain after a save, also after a failed one.

#### Scenario: First save

- **GIVEN** no config file and no config directory
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo creates the directory and the file, syncs the directory after the rename, and the file holds `hostname = "server-1"`

#### Scenario: Config file is a link

- **GIVEN** the config file is a link to another file
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo replaces the link with a regular file that holds the change, and the link's target is unchanged

#### Scenario: Link at the old temporary path

- **GIVEN** `config.toml.tmp` next to the config file is a link to another file
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo saves the config file, and the linked file is unchanged
