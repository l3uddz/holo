## MODIFIED Requirements

### Requirement: Checks before an upload

Before it uploads a run, holo SHALL check that every archive that the manifest marks complete is in the run folder with the size and the SHA-256 that the manifest records. holo SHALL not upload into a remote run folder that holds a file the local run does not have. In both cases holo SHALL warn, name the file, and leave the run not uploaded. After a failed check, only local runs confirmed on the remote SHALL count toward `backup_keep_local` in that pass.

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

#### Scenario: A newer unchecked run is damaged too

- **GIVEN** `backup_keep_local` and `backup_keep_remote` are 1, an empty remote, an older healthy local run, and two newer local runs whose archives changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo checks only the newest run, warns that its archive failed its check, exits 1, and keeps all three local runs

#### Scenario: Foreign file in the remote folder

- **GIVEN** the remote folder of the run holds `notes.txt`
- **WHEN** holo uploads the run
- **THEN** holo warns, names `notes.txt`, and copies no `manifest.toml`
