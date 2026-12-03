## MODIFIED Requirements

### Requirement: Content check of an upload

At its first upload, a command SHALL run `rclone backend features <remote run folder>`. When it lists a hash, holo SHALL check uploads with `rclone check`. Otherwise, when `rclone cryptcheck --one-way <empty folder> <remote run folder>` succeeds, holo SHALL use `rclone cryptcheck`. Otherwise holo SHALL use `rclone check`. In that case, and when a passing check logs that it could not check some hashes, holo SHALL warn once per command that the check compares only sizes.

#### Scenario: Crypt remote

- **GIVEN** `backup_remote` is an rclone `crypt` remote over a remote with hashes, and an archive on the remote has the right size but other bytes
- **WHEN** holo uploads the run
- **THEN** `rclone cryptcheck` fails and names the archive, holo copies no `manifest.toml`, and exits 1

#### Scenario: Remote without a hash

- **GIVEN** `backup_remote` has no hash and is not a crypt remote over one
- **WHEN** the user runs `holo backup upload` for two runs
- **THEN** holo warns once that the upload check compares only file sizes, and uploads both runs

#### Scenario: Remote that lists a hash but has none for a file

- **GIVEN** `backup_remote` lists a hash, and `rclone check` passes but logs `2 hashes could not be checked`
- **WHEN** the user runs `holo backup upload` for two runs
- **THEN** holo warns once that the upload check compares only the sizes of those files, and uploads both runs
