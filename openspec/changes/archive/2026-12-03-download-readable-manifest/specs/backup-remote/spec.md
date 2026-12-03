## MODIFIED Requirements

### Requirement: Download a run

`holo backup download <run|latest> [--host <host>]` SHALL copy an uploaded run into `backup_dir`. `latest` SHALL mean the newest uploaded run whose manifest holo can read, with a warning for each newer run it skips. `--host` SHALL read the folder of another host, such as the old host before a restore on a new one. holo SHALL refuse a run that exists in `backup_dir`, a run that is not uploaded, and a run whose manifest it cannot read, before it creates any folder.

#### Scenario: Restore an older run

- **GIVEN** the run `20261120T030000Z` is only on the remote
- **WHEN** the user runs `holo backup download 20261120T030000Z`
- **THEN** holo copies it into `backup_dir`, checks it, logs `✓ downloaded 20261120T030000Z`, and `holo restore 20261120T030000Z` can use it

#### Scenario: Newest manifest cut short

- **GIVEN** the newest uploaded run has a `manifest.toml` cut short, and an older uploaded run is readable
- **WHEN** the user runs `holo backup download latest`
- **THEN** holo warns that it cannot read the newest run, downloads the older one, and logs `✓ downloaded <older run>`
