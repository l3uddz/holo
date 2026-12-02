## MODIFIED Requirements

### Requirement: Checks before an upload

Before it uploads a run, holo SHALL check that every archive that the manifest marks complete is in the run folder with the size and the SHA-256 that the manifest records. holo SHALL not upload into a remote run folder that holds a file the local run does not have. In both cases holo SHALL warn, name the file, and leave the run not uploaded. A run that fails its own check SHALL not count as healthy for local retention in that pass.

#### Scenario: Archive missing locally

- **GIVEN** `apps/plex.tar.zst` was deleted from a run by hand
- **WHEN** holo uploads the run
- **THEN** holo warns, names the archive, and uploads nothing of that run

#### Scenario: Archive changed after the backup

- **GIVEN** `backup_keep_remote` is 1, an older run is uploaded, and one byte of an archive of a newer local run changed after the backup, at the same size
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, copies nothing of the newer run, exits 1, and keeps the older run on the remote

#### Scenario: The last good local run stays

- **GIVEN** `backup_keep_local` and `backup_keep_remote` are 1, an older healthy local run, an empty remote, and a newer local run whose archive changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, exits 1, and keeps both local runs

#### Scenario: Foreign file in the remote folder

- **GIVEN** the remote folder of the run holds `notes.txt`
- **WHEN** holo uploads the run
- **THEN** holo warns, names `notes.txt`, and copies no `manifest.toml`

### Requirement: Interrupted remote commands

On SIGINT, SIGTERM or SIGHUP, holo SHALL send the signal to rclone's process group, wait for it, stop the check before an upload between archives and between reads, start no later upload or deletion, and exit with 130, in `holo backup create`, `upload` and `download`.

#### Scenario: Signal during a download

- **WHEN** the user presses Ctrl-C during `holo backup download`
- **THEN** rclone stops, the folder stays `<run>.partial`, and holo exits with 130

#### Scenario: Signal after a written backup

- **GIVEN** `holo backup create` wrote its run and `backup_remote` is set
- **WHEN** a signal stops the upload or retention
- **THEN** holo warns `! upload interrupted; run holo backup upload to finish it` and exits with 130

#### Scenario: Signal during the check before an upload

- **WHEN** the user presses Ctrl-C while holo checks the archives of a run before its upload
- **THEN** holo stops reading the archives, uploads nothing of that run, keeps every local run, and exits with 130
