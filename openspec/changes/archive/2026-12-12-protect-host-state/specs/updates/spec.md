# Spec Delta

## MODIFIED Requirements

### Requirement: Atomic install

holo SHALL write a new binary to a new temporary file in the target's directory, with mode 0755, and then rename it over the target, so the target is always the old or the new file. holo's own target is the file it runs from. When that file, or a plugin's directory, was replaced or removed since holo read it, holo SHALL write nothing there, fail for it, and ask to run `holo update` again. When the directory is not writable, holo SHALL fail with an error that names it.

#### Scenario: Plugin directory replaced outside holo during the download

- **GIVEN** another program replaces the directory of `beta` while `holo update` downloads its new release
- **WHEN** the download ends
- **THEN** holo fails for `beta` with an error that it was replaced, and leaves the new installation unchanged

#### Scenario: Directory not writable

- **GIVEN** holo runs from a directory that the user cannot write to
- **WHEN** the user runs `holo update` and a newer release exists
- **THEN** holo fails with an error that names the directory, and leaves the binary and no temporary file behind

#### Scenario: A plugin directory changes during another download

- **GIVEN** holo has read the installed plugins `alpha` and `beta`
- **AND** another program replaces the directory of `beta` with a plugin from another repository while `alpha` downloads
- **WHEN** `holo update` tries to install an update for the original `beta`
- **THEN** holo reports the replacement, asks the user to retry, leaves both replacement files intact and exits with 1
