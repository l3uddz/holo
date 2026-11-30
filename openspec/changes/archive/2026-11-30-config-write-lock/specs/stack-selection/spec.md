## MODIFIED Requirements

### Requirement: Registry storage

holo SHALL store registered stacks in the `[stacks]` table of the config file, as `name = "/path"`. It SHALL apply the registration rules to these entries when it loads the file. A path that is not a TOML string SHALL be an error. `holo stack add` and `holo stack rm` SHALL change the table under the lock of the config file, and SHALL check their change against the file that they read under that lock.

#### Scenario: Stack path is not a string

- **GIVEN** the config file holds `[stacks]` with `media = 1`
- **WHEN** holo loads the file
- **THEN** it fails with an error that `stacks.media` must be a string

#### Scenario: Concurrent registrations

- **WHEN** ten `holo stack add` commands register ten different stacks at the same time
- **THEN** each succeeds, and `holo stack ls` lists all ten

#### Scenario: Same name at the same time

- **WHEN** two `holo stack add --name media` commands for two different stacks with different directory names run at the same time
- **THEN** one succeeds, the other fails with an error that a stack named `media` is already registered, and the config file holds one `media` entry
