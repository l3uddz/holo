## MODIFIED Requirements

### Requirement: Remote expiry

After the uploads, holo SHALL work out the window again from the runs that are uploaded now, and SHALL delete each uploaded run of its host outside it: first `rclone moveto` renames `manifest.toml` to `holo-expiring`, then `rclone delete --exclude /holo-expiring` and `rclone purge` delete the folder, marker last. It SHALL log `· removed run <name> from the remote` for each. holo SHALL never delete a folder with neither file, a folder outside its host's folder, or a name that is not a run time.

#### Scenario: Old remote runs removed

- **GIVEN** `backup_keep_remote` is `14` and 15 healthy uploaded runs
- **WHEN** `holo backup create` uploads a 16th healthy run
- **THEN** holo deletes the two oldest runs of its host, each first marked with `holo-expiring`, and no folder of another host

#### Scenario: Newer upload failed

- **GIVEN** `backup_keep_remote` is `1`, one healthy uploaded run, and a newer healthy local run whose upload fails
- **WHEN** remote expiry runs
- **THEN** holo keeps the uploaded run

#### Scenario: Leftover upload

- **GIVEN** an old folder without `manifest.toml` in the host folder
- **WHEN** remote expiry runs
- **THEN** holo leaves the folder in place

### Requirement: Finish an interrupted expiry

After it lists the remote and before its uploads, each upload or backup SHALL remove, in the same steps, every run folder of its host that has `holo-expiring` and no `manifest.toml`, and log `· finished removing run <name> from the remote`. A removal that fails SHALL warn, name the run, and make the command exit with 1 after the other steps.

#### Scenario: Purge failed in an earlier run

- **GIVEN** the removal of an expired run failed half way, so its folder holds `holo-expiring` and some archives but no `manifest.toml`
- **WHEN** the user runs `holo backup upload`
- **THEN** holo removes the folder and logs `· finished removing run <name> from the remote`
- **AND** a folder without `manifest.toml` and without `holo-expiring` stays in place
