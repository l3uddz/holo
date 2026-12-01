# Spec Delta

## ADDED Requirements

### Requirement: Transfer progress

During the `rclone copy` of an upload and of a download, holo SHALL pass `--stats 5s --stats-log-level NOTICE` and show the progress line of the `backup` capability from the `bytes` and `totalBytes` of rclone's stats. Stats SHALL never appear as rclone messages, also not with `-v`, and SHALL never be named in an error. Other rclone commands SHALL run without these flags.

#### Scenario: Long upload

- **GIVEN** a run of 400 GiB and a slow remote
- **WHEN** holo uploads the run on a terminal
- **THEN** a progress line under `→ uploading <run>` shows the bytes sent, the run's total, the speed and the time left, and disappears before `✓ uploaded <run>`
