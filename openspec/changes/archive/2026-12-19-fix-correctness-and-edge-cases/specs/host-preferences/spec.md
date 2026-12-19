# Spec Delta

## MODIFIED Requirements

### Requirement: Config file location

holo SHALL keep its preferences in a TOML file at `$HOLO_CONFIG` when that variable is set and not empty, otherwise at `$XDG_CONFIG_HOME/holo/config.toml` when `XDG_CONFIG_HOME` is set and absolute, otherwise at `$HOME/.config/holo/config.toml`. A missing file SHALL be an empty configuration. When the file is a link to a missing target, holo SHALL fail when it loads preferences. When none of these variables is set, holo SHALL fail with an error that says to set `HOLO_CONFIG` or `HOME`.

#### Scenario: Config file links to a missing target

- **GIVEN** the config file is a link to a missing target
- **WHEN** the user runs a command that loads preferences
- **THEN** holo exits with code 1 and reports `<path> is a link to a missing target, so holo cannot read it; mount its target or remove the link`

#### Scenario: Override with HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=/tmp/holo.toml`
- **WHEN** the user runs `holo config path`
- **THEN** stdout is `/tmp/holo.toml`

#### Scenario: Relative HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=holo.toml`
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo saves the file as `holo.toml` in the current directory

#### Scenario: Relative XDG_CONFIG_HOME is ignored

- **GIVEN** `HOLO_CONFIG` is unset, `XDG_CONFIG_HOME` is `relative/config`, and `HOME` is `/home/alice`
- **WHEN** the user runs `holo config path`
- **THEN** stdout is `/home/alice/.config/holo/config.toml`
