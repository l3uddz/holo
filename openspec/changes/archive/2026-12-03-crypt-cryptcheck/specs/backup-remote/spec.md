## MODIFIED Requirements

### Requirement: Upload a run

holo SHALL upload a run with `rclone copy <run folder> <remote run folder> --exclude /manifest.toml`. It SHALL then list the remote run folder and check that every file of the local run except `manifest.toml` is there with the same size, and run `rclone <check> --one-way <run folder> <remote run folder> --exclude /manifest.toml`, with the command of "Content check of an upload". Only when both pass SHALL it run `rclone copyto <run folder>/manifest.toml <remote run folder>/manifest.toml`.

#### Scenario: Run uploaded

- **GIVEN** `backup_remote` is set
- **WHEN** `holo backup create` writes the run `20261201T030000Z`
- **THEN** holo copies the archives, checks them, copies `manifest.toml` last, and logs `✓ uploaded 20261201T030000Z`

#### Scenario: Check fails

- **GIVEN** an archive on the remote has another size than the local one
- **WHEN** holo uploads the run
- **THEN** holo does not copy `manifest.toml`, warns and names the archive, and the run stays not uploaded

#### Scenario: Interrupted upload

- **WHEN** a signal stops holo during the upload of a run, before the copy of `manifest.toml` has finished on the remote
- **THEN** holo stops rclone, the run stays not uploaded, holo deletes no run, and exits with 130

## ADDED Requirements

### Requirement: Content check of an upload

At its first upload, a command SHALL run `rclone backend features <remote run folder>`. When it lists a hash, holo SHALL check uploads with `rclone check`. Otherwise, when `rclone cryptcheck --one-way <empty folder> <remote run folder>` succeeds, holo SHALL use `rclone cryptcheck`. Otherwise holo SHALL use `rclone check` and warn once that the check compares only file sizes.

#### Scenario: Crypt remote

- **GIVEN** `backup_remote` is an rclone `crypt` remote over a remote with hashes, and an archive on the remote has the right size but other bytes
- **WHEN** holo uploads the run
- **THEN** `rclone cryptcheck` fails and names the archive, holo copies no `manifest.toml`, and exits 1

#### Scenario: Remote without a hash

- **GIVEN** `backup_remote` has no hash and is not a crypt remote over one
- **WHEN** the user runs `holo backup upload` for two runs
- **THEN** holo warns once that the upload check compares only file sizes, and uploads both runs
