# Spec Delta

## MODIFIED Requirements

### Requirement: Backup topic covers Restic workflow

`holo agent backup` SHALL explain Restic backups: `RESTIC_PASSWORD` in `holo env` (with an offline copy), static `restic >= 0.18.0`, direct-to-remote streaming when `backup_keep_local = 0`, local repo + `restic copy` when `backup_keep_local >= 1`, GFS retention keys, `holo backup prune`, direct remote `show`, `verify`, `rm`, and `restore --remote`, and scheduled verification (`backup_verify_days`, `backup_verify_data`).

#### Scenario: Backup topic documents Restic workflow

- **WHEN** a user or coding agent runs `holo agent backup`
- **THEN** stdout describes `RESTIC_PASSWORD`, static `restic` 0.18.0+, direct-to-remote `backup_keep_local = 0`, GFS retention keys, `holo backup prune`, `backup_verify_days`, `backup_verify_data`, and `holo restore <run> <service> --remote`, and omits removed `holo backup download` commands
