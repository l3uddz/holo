# Spec Delta

## MODIFIED Requirements

### Requirement: Plugins directory

holo SHALL keep managed plugins in `$XDG_DATA_HOME/holo/plugins`, or `$HOME/.local/share/holo/plugins` when `XDG_DATA_HOME` is unset or empty. With neither set, no plugin is managed, and `holo plugin` fails with a hint to set one. Each plugin SHALL be a directory `<name>` with executable `holo-<name>` and regular file `release.toml` (never a symbolic link, at most 4 KiB) holding `repo` and `version`. holo SHALL ignore entries starting with `.`.

#### Scenario: Installed plugin

- **GIVEN** the plugin `health` was installed from `example/holo-health` at `v1.2.0`
- **THEN** `~/.local/share/holo/plugins/health/` holds `holo-health` and a `release.toml` with `repo = "example/holo-health"` and `version = "1.2.0"`

#### Scenario: Symlinked or oversized release.toml

- **GIVEN** a plugin directory contains a `release.toml` that is a symbolic link or exceeds 4 KiB
- **WHEN** holo reads the plugin metadata
- **THEN** holo refuses `release.toml` without following the symlink or reading unbounded bytes

### Requirement: Remove a plugin

`holo plugin rm <name>` SHALL validate `<name>` as a plugin name before inspecting the filesystem, and SHALL remove the plugin's directory, broken or not, so the plugin disappears in one rename. An unknown name SHALL be an error that points to `holo plugin ls`. A filesystem error other than a missing directory when inspecting the plugin SHALL be reported instead of saying the plugin is not installed.

#### Scenario: Remove an installed plugin

- **GIVEN** the plugin `health` is installed, and no `holo-health` is on `PATH`
- **WHEN** the user runs `holo plugin rm health`
- **THEN** `holo plugin ls` no longer lists it, and `holo health` fails as an unknown command

#### Scenario: Invalid plugin name

- **WHEN** the user runs `holo plugin rm ../other` or `holo plugin rm .hidden`
- **THEN** holo fails with an invalid plugin name error without accessing the filesystem

#### Scenario: Unreadable plugins directory

- **GIVEN** the plugins directory denies search permission
- **WHEN** the user runs `holo plugin rm health`
- **THEN** holo reports the filesystem permission error rather than saying `health` is not installed
