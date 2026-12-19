# plugin-registry Specification

## Purpose

Define how users install, list, and remove `holo-<name>` plugins from GitHub releases, which holo keeps in its own directory and updates with `holo update`.

## Requirements

### Requirement: Plugins directory

holo SHALL keep managed plugins in `$XDG_DATA_HOME/holo/plugins`, or `$HOME/.local/share/holo/plugins` when `XDG_DATA_HOME` is unset or empty. With neither set, no plugin is managed, and `holo plugin` fails with a hint to set one. Each plugin SHALL be a directory `<name>` with executable `holo-<name>` and regular file `release.toml` (never a symbolic link, at most 4 KiB) holding `repo` and `version`. holo SHALL ignore entries starting with `.`.

#### Scenario: Installed plugin

- **GIVEN** the plugin `health` was installed from `example/holo-health` at `v1.2.0`
- **THEN** `~/.local/share/holo/plugins/health/` holds `holo-health` and a `release.toml` with `repo = "example/holo-health"` and `version = "1.2.0"`

#### Scenario: Symlinked or oversized release.toml

- **GIVEN** a plugin directory contains a `release.toml` that is a symbolic link or exceeds 4 KiB
- **WHEN** holo reads the plugin metadata
- **THEN** holo refuses `release.toml` without following the symlink or reading unbounded bytes

### Requirement: Add a plugin

`holo plugin add <name> <owner/repo>` SHALL check the name with the plugin-name rule and against the built-in commands, including `help`, and that the repository is `owner/repo`. It SHALL download and check the latest release first, then create the plugin's directory with both files in one rename. It SHALL fail and change nothing when the plugin is already installed, or the latest tag is not `vMAJOR.MINOR.PATCH`.

#### Scenario: New plugin

- **GIVEN** the latest release of `example/holo-health` is `v1.2.0`, with the asset `holo-health-x86_64-unknown-linux-musl.tar.gz`
- **WHEN** the user runs `holo plugin add health example/holo-health`
- **THEN** holo installs the plugin `health` at version 1.2.0, logs that, and `holo health` runs it

#### Scenario: Already installed

- **GIVEN** the plugin `health` is installed
- **WHEN** the user runs `holo plugin add health other/repo`
- **THEN** holo fails with an error that `health` is already installed, and changes nothing

#### Scenario: Name of a built-in command

- **WHEN** the user runs `holo plugin add docker example/holo-docker` or `holo plugin add help example/holo-help`
- **THEN** holo fails with an error that the name is a built-in command

### Requirement: Report plugin installation errors

Only a not-found error when checking the target path SHALL count as an absent plugin. `holo plugin add` SHALL report an existing target as already installed and leave it in place. Other errors when checking the target path or renaming the directory SHALL report the target path and the cause.

#### Scenario: An empty directory at the target

- **GIVEN** an empty directory appears at the target path during a plugin download
- **WHEN** holo tries to install the plugin
- **THEN** holo reports that the plugin is already installed and leaves the directory empty

### Requirement: List plugins

`holo plugin ls` SHALL print one line for each managed plugin on stdout, in name order and aligned columns: the name, its repository, and its version. A plugin directory without a valid `release.toml` or binary SHALL be listed as `broken`. With no plugin, it SHALL print nothing and log that none is installed.

#### Scenario: Two plugins

- **GIVEN** the plugins `health` (`example/holo-health`, 1.2.0) and `dns` (`example/holo-dns`, 0.3.1)
- **WHEN** the user runs `holo plugin ls`
- **THEN** stdout lists `dns` and then `health`, each with its repository and version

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

### Requirement: Plugin changes share the backup lock

`holo plugin add` and `holo plugin rm` SHALL take the exclusive `backup.lock` next to the configuration file before changing a plugin. If another command holds the lock, they SHALL fail at once and report that the backup lock is held. `holo plugin ls` SHALL run without taking the lock.

#### Scenario: Backup running

- **GIVEN** a backup holds the lock
- **WHEN** the user runs `holo plugin add` or `holo plugin rm`
- **THEN** the command fails, reports that the backup lock is held, and changes no plugin

### Requirement: Broken plugins

When a managed plugin is broken, `holo <name>` and `holo update` SHALL fail for it with an error that suggests `holo plugin rm <name>` and then `holo plugin add`, without quoting its `release.toml`. When its entry can't be read for a reason other than being absent, holo SHALL fail with that error instead of looking on `PATH`.

#### Scenario: Missing release record

- **GIVEN** the directory of the plugin `health` has no `release.toml`
- **WHEN** the user runs `holo health`
- **THEN** holo fails with an error that `health` is broken and suggests `holo plugin rm health`, and runs nothing
