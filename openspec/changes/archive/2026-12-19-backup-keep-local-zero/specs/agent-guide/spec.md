## ADDED Requirements

### Requirement: Backup topic covers zero local retention

`holo agent backup` SHALL explain `backup_keep_local = 0` when `backup_remote` is configured: holo stages one run in `backup_dir`, removes the local copy only after upload and post-upload verification succeed, keeps failed uploads locally for retry with `holo backup upload`, and retains the last-known run size for `backup_min_free` and `--dry-run` estimates.

#### Scenario: Backup topic explains backup_keep_local 0

- **WHEN** a user or coding agent runs `holo agent backup`
- **THEN** stdout describes `backup_keep_local` set to `0` with `backup_remote`, including post-upload local removal and keeping failed uploads for `holo backup upload`
