# Spec Delta

## MODIFIED Requirements

### Requirement: Host-side rclone bridge for helper containers

When `holo-helper` accesses a remote repository (direct-to-remote backup or remote restore), holo SHALL keep the container on `--network none` with no `rclone` config mounted inside it. holo SHALL run `rclone serve restic --stdio --b2-hard-delete <remote_repo>` unconditionally on the host (regardless of remote backend type) and bridge it over a mode-`0700` Unix domain socket directory using `__helper restic-bridge <socket> bridge`.

#### Scenario: Direct-to-remote backup keeps credentials out of helper container

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is `r2:example-backups`
- **WHEN** `holo backup create` backs up `plex`
- **THEN** the helper container runs with `--network none`, mounts no `rclone.conf`, and streams chunks through the host-side `rclone serve restic --stdio --b2-hard-delete` bridge

#### Scenario: Non-B2 remote still passes --b2-hard-delete unconditionally

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is an S3, Cloudflare R2, Google Drive, or alias remote
- **WHEN** holo starts the host-side bridge for backup or restore
- **THEN** holo invokes `rclone serve restic --stdio --b2-hard-delete <remote_repo>` without inspecting the remote backend type
