## ADDED Requirements

### Requirement: GFS backup retention preferences

`backup_keep_daily` (`HOLO_BACKUP_KEEP_DAILY`), `backup_keep_weekly` (`HOLO_BACKUP_KEEP_WEEKLY`), and `backup_keep_monthly` (`HOLO_BACKUP_KEEP_MONTHLY`) SHALL apply to remote retention only (never local), each having no default and accepting `0` to `1000`. Setting or unsetting any remote retention key so that all four of `backup_keep_remote`, `backup_keep_daily`, `backup_keep_weekly`, and `backup_keep_monthly` evaluate to `0` SHALL save the change and log a warning.

#### Scenario: GFS schedule with zero keep-last

- **GIVEN** `backup_keep_daily` is `7`, `backup_keep_weekly` is `4`, and `backup_keep_monthly` is `6`
- **WHEN** the user runs `holo config set backup_keep_remote 0`
- **THEN** holo saves `0` and logs no warning

#### Scenario: All remote retention counts set to zero warns

- **GIVEN** `backup_keep_daily`, `backup_keep_weekly`, and `backup_keep_monthly` are unset
- **WHEN** the user runs `holo config set backup_keep_remote 0`
- **THEN** holo saves `0` and logs a warning that at least one remote retention count must be at least `1`

#### Scenario: Out-of-range GFS retention value

- **WHEN** the user runs `holo config set backup_keep_daily 1001` or `holo config set backup_keep_monthly many`
- **THEN** holo fails with an error naming the valid range (`0 to 1000`), and leaves the file unchanged

## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only `data_dir`, `stacks_dir`, `backup_dir`, `backup_remote`, `backup_keep_local`, `backup_keep_remote`, `backup_keep_daily`, `backup_keep_weekly`, `backup_keep_monthly`, `backup_min_free`, `backup_notify`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, `autoheal_label`, and `template_repos`, as `HOLO_<KEY>`.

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

#### Scenario: GFS retention keys

- **WHEN** the user runs `holo config set backup_keep_daily 7`
- **THEN** `holo config get backup_keep_daily` prints `7`, and `docker` and plugins get `HOLO_BACKUP_KEEP_DAILY=7`

### Requirement: Backup folder

`backup_dir` (`HOLO_BACKUP_DIR`) SHALL name the folder whose `repo` subdirectory holds the local Restic backup repository when `backup_keep_local` is at least `1`. Its default SHALL be `holo-backups` inside the home folder named by `HOME`, as an absolute path. When `HOME` is unset or empty, `backup_dir` SHALL have no default, and local backup or restore commands SHALL fail and say to set it.

#### Scenario: Default from HOME

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** the user runs `holo config get backup_dir`
- **THEN** stdout is `/home/alice/holo-backups`

#### Scenario: Set by the user

- **WHEN** the user runs `holo config set backup_dir /srv/backups`
- **THEN** local backups use the Restic repository at `/srv/backups/repo`

### Requirement: Backup retention preferences

`backup_keep_local` (`HOLO_BACKUP_KEEP_LOCAL`) SHALL be a whole number from `0` to `1000` (default `1`), and `backup_keep_remote` (`HOLO_BACKUP_KEEP_REMOTE`) SHALL be a whole number from `0` to `1000` (default `14`). Setting `backup_keep_local` to `0` while `backup_remote` is unset, or unsetting `backup_remote` while `backup_keep_local` is `0`, SHALL save the change and warn that `holo backup create` requires `backup_remote`.

#### Scenario: Keep more runs

- **WHEN** the user runs `holo config set backup_keep_local 5`
- **THEN** `holo config get backup_keep_local` prints `5`

#### Scenario: Zero local runs with remote set

- **GIVEN** `backup_remote` is set to `holo_backup:`
- **WHEN** the user runs `holo config set backup_keep_local 0`
- **THEN** `holo config get backup_keep_local` prints `0` and stderr logs no warning

#### Scenario: Zero local runs without remote warns

- **GIVEN** `backup_remote` is not set
- **WHEN** the user runs `holo config set backup_keep_local 0`
- **THEN** holo saves `0` and logs a warning that `backup_remote` is required for `holo backup create` while `backup_keep_local` is `0`

#### Scenario: Unsetting backup_remote while backup_keep_local is 0 warns

- **GIVEN** `backup_remote` is `holo_backup:` and `backup_keep_local` is `0`
- **WHEN** the user runs `holo config unset backup_remote`
- **THEN** holo removes `backup_remote` and logs a warning that `backup_remote` is required for `holo backup create` while `backup_keep_local` is `0`

#### Scenario: Zero runs

- **WHEN** the user runs `holo config set backup_keep_remote 1001` or `holo config set backup_keep_local many`
- **THEN** holo fails with an error naming the valid range (`0 to 1000`), and leaves the file unchanged
