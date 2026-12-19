# Spec Delta

## MODIFIED Requirements

### Requirement: Value validation

Every value SHALL be non-empty and free of whitespace and NUL characters. `data_dir`, `stacks_dir`, and `backup_dir` SHALL each be an absolute path that is not `/` and has no `..` part. `docker_network`, `tunnel_network`, and `direct_network` SHALL start with a letter or digit, then use only letters, digits, `_`, `.`, and `-`. `public_ip` and `lan_ip` SHALL be IPv4 or IPv6 addresses.

#### Scenario: Invalid value

- **WHEN** the user runs `holo config set public_ip nope`
- **THEN** holo fails with `public_ip must be an IP address` and leaves the file unchanged

#### Scenario: Invalid value in the file

- **GIVEN** the file holds `data_dir = "relative"`
- **WHEN** holo loads the file
- **THEN** it fails with an error that `data_dir` must be an absolute path

#### Scenario: Value containing a NUL byte

- **GIVEN** `config.toml` holds a preference value containing a NUL character (`\0`)
- **WHEN** holo loads the configuration or validates the value
- **THEN** holo rejects the value before exporting environment variables or running commands

#### Scenario: Invalid tunnel network

- **WHEN** the user runs `holo config set tunnel_network -tunnel`
- **THEN** holo fails with an error that `tunnel_network` must start with a letter or digit

#### Scenario: Relative stacks home

- **WHEN** the user runs `holo config set stacks_dir stacks`
- **THEN** holo fails with an error that `stacks_dir` must be an absolute path, and leaves the file unchanged
