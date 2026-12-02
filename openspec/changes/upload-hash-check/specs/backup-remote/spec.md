## MODIFIED Requirements

### Requirement: Checks before an upload

Before it uploads a run, holo SHALL check that every archive that the manifest marks complete is in the run folder with the size and the SHA-256 that the manifest records. holo SHALL not upload into a remote run folder that holds a file the local run does not have. In both cases holo SHALL warn, name the file, and leave the run not uploaded.

#### Scenario: Archive missing locally

- **GIVEN** `apps/plex.tar.zst` was deleted from a run by hand
- **WHEN** holo uploads the run
- **THEN** holo warns, names the archive, and uploads nothing of that run

#### Scenario: Archive changed after the backup

- **GIVEN** `backup_keep_remote` is 1, an older run is uploaded, and one byte of an archive of a newer local run changed after the backup, at the same size
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, copies nothing of the newer run, exits 1, and keeps the older run on the remote

#### Scenario: Foreign file in the remote folder

- **GIVEN** the remote folder of the run holds `notes.txt`
- **WHEN** holo uploads the run
- **THEN** holo warns, names `notes.txt`, and copies no `manifest.toml`

### Requirement: Upload output

holo SHALL log `→ uploading <run>` before an upload, the details `checking <run> before the upload` and, after the copy, `checking <run> on the remote`, and `✓ uploaded <run>` after verification. holo SHALL use `--use-json-log` for every rclone command. By default, holo SHALL omit messages from successful commands and expected exit-3 listings. With `-v` it SHALL show each message as a live detail line. A line that cannot be read as a JSON log SHALL count as plain text.

#### Scenario: Upload lines

- **WHEN** holo uploads the run `20261201T030000Z`
- **THEN** stderr shows `→ uploading 20261201T030000Z`, then `checking 20261201T030000Z before the upload`, then `checking 20261201T030000Z on the remote`, then `✓ uploaded 20261201T030000Z`

