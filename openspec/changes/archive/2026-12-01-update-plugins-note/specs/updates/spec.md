## MODIFIED Requirements

### Requirement: Update holo and its plugins

`holo update` SHALL check holo's own repository, `l3uddz/holo`, first, then each managed plugin in name order, then the managed template files. For each one whose latest release is newer than the installed version, it SHALL download, check, and install that release, and log an `info` line with the name and both versions. For each one that is current, or newer than the latest release, it SHALL log that it is up to date. It SHALL exit with 0 when every check and install succeeded.

#### Scenario: Newer release of holo

- **GIVEN** holo 0.1.0 is installed and the latest release of `l3uddz/holo` is `v0.1.1`
- **WHEN** the user runs `holo update`
- **THEN** holo replaces its own binary with the one from `v0.1.1`, logs that holo was updated from 0.1.0 to 0.1.1, and finishes with the new binary

#### Scenario: Everything current

- **GIVEN** holo and every managed plugin match their latest releases, and every managed template file is at its current version
- **WHEN** the user runs `holo update`
- **THEN** holo changes no file, logs that each one is up to date, and exits with 0

#### Scenario: No managed plugins in an update

- **GIVEN** the managed plugins directory is missing or empty
- **WHEN** `holo update` reaches the plugin step, with or without `--check`, including after a self-update
- **THEN** holo logs `· no plugins are installed` once on stderr, after the holo step and before the template step

### Requirement: Check without installing

`holo update --check` SHALL print one line on stdout for holo, for each managed plugin, and then for each managed template file, in aligned columns. A holo or plugin line is the name, the installed version, and then `-> <latest>`, `up to date`, or `invalid tag <tag>`; a broken plugin's line SHALL be its name and `broken`, and a plugin whose check failed SHALL end in `failed`. It SHALL download no archive and change no file.

#### Scenario: Update available

- **GIVEN** holo 0.1.0 is installed, the latest release is `v0.1.1`, and no plugin or managed template file exists
- **WHEN** the user runs `holo update --check`
- **THEN** stdout is the line `holo  0.1.0  -> 0.1.1`, stderr includes the single note `· no plugins are installed`, and no file changes
