## MODIFIED Requirements

### Requirement: File permissions

holo SHALL write `env.toml` atomically through a new temporary file with mode 0600, which no other process can have opened, and SHALL create the directory when it is missing. It SHALL change `env.toml` only under the lock of the config file, after reading it again under that lock. When it loads a file that other users can read, holo SHALL warn with the path and the `chmod 600` command, and keep going.

#### Scenario: Readable by others

- **GIVEN** `env.toml` has mode 0644
- **WHEN** the user runs any `holo` command that loads it
- **THEN** holo warns that other users can read the file and suggests `chmod 600 <path>`

#### Scenario: Concurrent stores

- **WHEN** ten `holo env set` commands with ten different names run at the same time
- **THEN** each succeeds, and `env.toml` holds all ten variables with mode 0600

#### Scenario: Store and preference at the same time

- **WHEN** `holo env set TUNNEL_TOKEN` and `holo config set hostname server-1` run at the same time
- **THEN** both succeed, and each file holds its change
