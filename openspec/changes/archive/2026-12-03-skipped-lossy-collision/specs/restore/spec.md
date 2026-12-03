## MODIFIED Requirements

### Requirement: Existing config and stacks

holo SHALL skip identical config files and stack folders, ignoring skipped archive entries and unreadable live entries in stack comparisons. A skipped entry SHALL never hide a member that the archive holds. To replace a different file or stack, holo SHALL require `--overwrite-config` and first rename the old copy to `<path>.replaced-<time>`. If an identical config file needs only new target owner IDs, holo SHALL keep the old file aside and write the IDs.

#### Scenario: Different config

- **GIVEN** a config file that differs from the archived one
- **WHEN** the user runs `holo restore latest`
- **THEN** holo fails before any change and names `--overwrite-config`

#### Scenario: Same host after data loss

- **GIVEN** the config and stacks match the run
- **WHEN** the user runs `holo restore latest`
- **THEN** holo notes that the config and stacks are unchanged, and restores the apps

#### Scenario: Skipped member whose name is not UTF-8

- **GIVEN** a stack folder with a Unix socket whose name has a byte that is not UTF-8, which the backup skipped and listed in the manifest with U+FFFD
- **WHEN** the user runs `holo restore latest --config` and the stack has not changed
- **THEN** holo ignores the socket in the comparison and skips the stack as identical

#### Scenario: Skipped member beside an archived file

- **GIVEN** a stack folder with a Unix socket `sock\xe8`, which the backup skipped and listed with U+FFFD, and a regular file `sock\xe9`, which it archived, where the escapes are bytes that are not UTF-8
- **WHEN** the regular file is deleted and the user runs `holo restore latest --config`
- **THEN** holo fails before any change and names `--overwrite-config`, and with that option it restores the file
