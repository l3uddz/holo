# Spec Delta

## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only the keys `data_dir`, `stacks_dir`, `backup_dir`, `backup_remote`, `backup_keep_local`, `backup_keep_remote`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, and `autoheal_label`, and export each as `HOLO_` plus the key in upper case (`HOLO_DATA_DIR`).

#### Scenario: Defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get data_dir`
- **THEN** stdout is `/opt`

#### Scenario: Unknown key

- **WHEN** the user runs `holo config set nope x`, or the file holds the key `nope`
- **THEN** holo fails and names the unknown key

#### Scenario: Docker GID

- **WHEN** the user runs `holo config set docker_gid 989`
- **THEN** `holo config get docker_gid` prints `989`, and `docker` and plugins get `HOLO_DOCKER_GID=989`

## ADDED Requirements

### Requirement: Keys with defaults

Only `data_dir` (`/opt`), `stacks_dir`, `backup_dir`, `backup_keep_local` (`2`), `backup_keep_remote` (`14`), `docker_network` (`holo`) and the ingress keys SHALL have defaults.

#### Scenario: Backup retention defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get backup_keep_local` and `holo config get backup_keep_remote`
- **THEN** stdout is `2` and `14`, and `holo config get backup_remote` fails with an error that `backup_remote` is not set

### Requirement: Backup remote preference

`backup_remote` SHALL name an rclone remote and an optional path in it, as `<remote>:` or `<remote>:<path>`. The remote name SHALL start with a letter or digit and use only letters, digits, `_`, `.` and `-`. The path SHALL be relative and have no `..` part. holo SHALL not check that the remote exists when the value is set.

#### Scenario: Remote set

- **WHEN** the user runs `holo config set backup_remote holo_backup:`
- **THEN** `holo config get backup_remote` prints `holo_backup:`, and plugins get `HOLO_BACKUP_REMOTE=holo_backup:`

#### Scenario: Remote with a path

- **WHEN** the user runs `holo config set backup_remote holo_backup:servers`
- **THEN** holo saves the value

#### Scenario: Not a remote

- **WHEN** the user runs `holo config set backup_remote /srv/copy` or `holo config set backup_remote holo_backup:../other`
- **THEN** holo fails with an error that `backup_remote` must be an rclone remote such as `name:` or `name:path`, and leaves the file unchanged

### Requirement: Backup retention preferences

`backup_keep_local` and `backup_keep_remote` SHALL be whole numbers from 1 to 1000.

#### Scenario: Keep more runs

- **WHEN** the user runs `holo config set backup_keep_local 5`
- **THEN** `holo config get backup_keep_local` prints `5`

#### Scenario: Zero runs

- **WHEN** the user runs `holo config set backup_keep_remote 0` or `holo config set backup_keep_local many`
- **THEN** holo fails with an error that the key must be a number from 1 to 1000, and leaves the file unchanged
