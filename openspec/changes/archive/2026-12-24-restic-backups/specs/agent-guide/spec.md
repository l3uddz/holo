## ADDED Requirements

### Requirement: Backup topic covers Restic workflow

`holo agent backup` SHALL explain Restic backups: `RESTIC_PASSWORD` in `holo env` (with an offline copy), static `restic >= 0.18.0`, direct-to-remote streaming when `backup_keep_local = 0`, local repo + `restic copy` when `backup_keep_local >= 1`, GFS retention keys, `holo backup prune`, and direct remote `show`, `verify`, `rm`, and `restore --remote`.

#### Scenario: Backup topic documents Restic workflow

- **WHEN** a user or coding agent runs `holo agent backup`
- **THEN** stdout describes `RESTIC_PASSWORD`, static `restic` 0.18.0+, direct-to-remote `backup_keep_local = 0`, GFS retention keys, `holo backup prune`, and `holo restore <run> <service> --remote`, and omits removed `holo backup download` commands

## REMOVED Requirements

### Requirement: Backup topic covers zero local retention

**Reason**: Replaced by `Backup topic covers Restic workflow`, since `backup_keep_local = 0` now streams directly to the remote Restic repository instead of staging and deleting local tar runs.
**Migration**: None required.
