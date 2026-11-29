## Purpose

Define how users register, list, and remove `holo-<name>` plugins that holo installs from GitHub releases and keeps current with `holo update`.

## ADDED Requirements

### Requirement: Add a plugin

`holo plugin add <name> <owner/repo>` SHALL check the name with the plugin-name rule, check that the repository has the form `owner/repo`, install the latest release of `holo-<name>` from it, and then record the plugin under `[plugins]` in the config file, with its repository and installed version. When the install fails, holo SHALL record nothing.

#### Scenario: New plugin

- **GIVEN** the latest release of `example/holo-backup` is `v1.2.0`, with the asset `holo-backup-x86_64-unknown-linux-musl.tar.gz`
- **WHEN** the user runs `holo plugin add backup example/holo-backup`
- **THEN** holo installs `holo-backup` next to its own binary, records `backup` with the repository `example/holo-backup` and the version `1.2.0`, and `holo backup` runs it

#### Scenario: Name already registered

- **GIVEN** the plugin `backup` is registered
- **WHEN** the user runs `holo plugin add backup other/repo`
- **THEN** holo fails with an error that `backup` is already registered, and changes nothing

#### Scenario: Name of a built-in command

- **WHEN** the user runs `holo plugin add docker example/holo-docker`
- **THEN** holo fails with an error that `docker` is a built-in command

### Requirement: Install location

holo SHALL install a plugin as `holo-<name>` in the directory that holds holo's own binary, and SHALL refuse to overwrite a file there that it did not install for a registered plugin.

#### Scenario: File already present

- **GIVEN** a file `holo-backup` exists next to holo, and `backup` is not registered
- **WHEN** the user runs `holo plugin add backup example/holo-backup`
- **THEN** holo fails with an error that the file exists, and changes nothing

### Requirement: List plugins

`holo plugin ls` SHALL print one line for each registered plugin on stdout, in name order: the name, its repository, and its installed version, in aligned columns. With no plugin registered, it SHALL print nothing and log that none is registered.

#### Scenario: Two plugins

- **GIVEN** the plugins `backup` (`example/holo-backup`, 1.2.0) and `dns` (`example/holo-dns`, 0.3.1)
- **WHEN** the user runs `holo plugin ls`
- **THEN** stdout lists `backup` and then `dns`, each with its repository and version

### Requirement: Remove a plugin

`holo plugin rm <name>` SHALL remove the plugin from `[plugins]` and delete `holo-<name>` from holo's directory. An unknown name SHALL be an error that points to `holo plugin ls`. When the binary is already missing, holo SHALL still unregister the plugin and log that.

#### Scenario: Remove a registered plugin

- **GIVEN** the plugin `backup` is registered and installed
- **WHEN** the user runs `holo plugin rm backup`
- **THEN** `holo-backup` is gone, `holo plugin ls` no longer lists it, and `holo backup` fails as an unknown command

### Requirement: Registry in the config file

The `[plugins]` table SHALL map each name to a table with the strings `repo` and `version`. holo SHALL check the table when it loads the file: an invalid name, repository, or version SHALL be an error that names the entry. `holo config set` and `unset` SHALL keep the table.

#### Scenario: Invalid entry

- **GIVEN** the config file holds `[plugins.backup]` with `repo = "not a repo"`
- **WHEN** holo loads the file
- **THEN** it fails with an error that names the plugin `backup` and its repository
