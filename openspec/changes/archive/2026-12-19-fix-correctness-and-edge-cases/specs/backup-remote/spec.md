# Spec Delta

## ADDED Requirements

### Requirement: Distinct local finished and partial runs in combined listing

When `backup_dir` contains both a finished run `<run>` and an incomplete folder `<run>.partial` with the same timestamp, `holo backup ls --all` SHALL preserve both entries as distinct rows instead of letting one overwrite the other.

#### Scenario: Same-timestamp local finished and partial runs stay distinct

- **GIVEN** `backup_dir` contains both `20261202T030000Z` and `20261202T030000Z.partial`
- **WHEN** the user runs `holo backup ls --all`
- **THEN** stdout lists both runs without overwriting one entry with the other

## MODIFIED Requirements

### Requirement: rclone settings that skip files

holo SHALL remove from rclone's environment every `RCLONE_*` variable that selects, redirects, logs, or skips files — including `RCLONE_MAX_SIZE`, `RCLONE_EXCLUDE`, `RCLONE_HASH_FILTER`, `RCLONE_COMPARE_DEST`, `RCLONE_LOG_FILE`, `RCLONE_SYSLOG`, `RCLONE_IGNORE_ERRORS`, `RCLONE_BACKUP_DIR`, `RCLONE_SUFFIX*`, `RCLONE_IMMUTABLE`, `RCLONE_MAX_DELETE*`, and `RCLONE_NO_CHECK_DEST` — and keep every other variable, such as backend settings.

#### Scenario: Size filter set

- **GIVEN** `RCLONE_MAX_SIZE=50M` and a run with a 100 MiB archive
- **WHEN** holo uploads the run
- **THEN** the archive reaches the remote and the run counts as uploaded

#### Scenario: Disruptive rclone logging or backup-dir variables set

- **GIVEN** `RCLONE_LOG_FILE=/tmp/rclone.log`, `RCLONE_IGNORE_ERRORS=true`, or `RCLONE_BACKUP_DIR=remote:trash` is set in the environment
- **WHEN** holo invokes rclone
- **THEN** holo strips those variables from rclone's environment while keeping backend configuration variables

### Requirement: Private and checked downloads

holo SHALL download into a new folder `<run>.partial` with mode 0700 and set each file to mode 0600. If `<run>.partial` exists, holo SHALL fail, name it, and say to remove it. holo SHALL check the SHA-256, manifest host ownership, and contents of each complete archive, report its path inside the run, and stop verification promptly on interruption. holo SHALL rename the folder to `<run>` only after all checks pass.

#### Scenario: Damaged download

- **WHEN** a downloaded archive does not match its SHA-256 in the manifest
- **THEN** holo fails, reports the archive by its path inside the run, and leaves the folder as `<run>.partial`

#### Scenario: Run with a failed app

- **GIVEN** an uploaded run whose manifest marks the app `plex` as failed
- **WHEN** the user downloads it
- **THEN** holo checks the other archives and publishes the run

#### Scenario: Interrupted during post-download verification

- **GIVEN** `holo backup download` has downloaded archives and is verifying them before rename
- **WHEN** the user presses Ctrl-C
- **THEN** holo stops verifying promptly, leaves `<run>.partial` unpublished, and exits with 130
