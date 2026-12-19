## ADDED Requirements

### Requirement: Failed upload checks with zero local retention

When `backup_keep_local` is `0` and any run fails its pre-upload archive check in this pass, local retention SHALL delete only local runs confirmed on the remote, keeping every un-uploaded local run (including older healthy local runs outside the pending remote window).

#### Scenario: The last good local run stays with zero local retention

- **GIVEN** `backup_keep_local` is `0`, `backup_keep_remote` is `1`, an older healthy local run, an empty remote, and a newer local run whose archive changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, exits 1, and keeps both local runs

## MODIFIED Requirements

### Requirement: Upload what is missing

After `holo backup create` writes a run, and when the user runs `holo backup upload`, holo SHALL upload, oldest first, each local run in the remote window whose manifest names this host and that is not uploaded. It SHALL not upload expired runs, `.partial` folders, or runs of another host. When an upload fails, holo SHALL warn with the run and the error, go on with the next run, and exit with 1 at the end. With `backup_keep_local` `0`, upload refreshes the estimate cache before local retention.

#### Scenario: Catch up after a failed upload

- **GIVEN** the upload of `20261201T030000Z` failed, and the remote works again
- **WHEN** `holo backup create` writes `20261202T030000Z`
- **THEN** holo uploads `20261201T030000Z`, then `20261202T030000Z`

#### Scenario: Upload by hand

- **GIVEN** two local runs in the window that are not uploaded
- **WHEN** the user runs `holo backup upload`
- **THEN** holo uploads both, makes no new run, applies remote expiry and local retention, and exits with 0

#### Scenario: Upload by hand with zero local retention

- **GIVEN** `backup_keep_local` is `0`, and `20261201T030000Z` remained in `backup_dir` after an earlier failed upload
- **WHEN** the user runs `holo backup upload` and the upload plus post-upload verification succeed
- **THEN** holo uploads and verifies `20261201T030000Z`, updates the cached last healthy run metadata, removes the local folder `20261201T030000Z` from `backup_dir`, and exits with 0

#### Scenario: Nothing to upload

- **WHEN** the user runs `holo backup upload` and every local run in the window is uploaded
- **THEN** holo notes `· every run is on the remote` and exits with 0

#### Scenario: No local run of this host

- **GIVEN** every finished local run belongs to another host
- **WHEN** the user runs `holo backup upload`
- **THEN** holo notes ``· no finished local run of host `<hostname>` to upload`` and exits with 0

#### Scenario: Downloaded run of another host

- **GIVEN** `backup_dir` holds a run that `holo backup download --host old` fetched
- **WHEN** `holo backup create` uploads what is missing
- **THEN** holo does not upload that run
