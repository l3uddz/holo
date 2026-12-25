# Spec Delta

## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only these keys (exported as `HOLO_<KEY>`): data_dir, stacks_dir, backup_dir, backup_remote, backup_keep_local, backup_keep_remote, backup_keep_daily, backup_keep_weekly, backup_keep_monthly, backup_min_free, backup_notify, backup_verify_days, backup_verify_data, docker_network, public_domain, public_ip, lan_ip, hostname, timezone, user, uid, gid, docker_gid, tunnel_network, direct_network, dockflare_public_group, dockflare_private_group, autoheal_label, and template_repos.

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

#### Scenario: Scheduled verification keys

- **WHEN** the user runs `holo config set backup_verify_days 14` and `holo config set backup_verify_data 5%`
- **THEN** `holo config get backup_verify_days` prints `14`, `holo config get backup_verify_data` prints `5%`, and `docker` and plugins get `HOLO_BACKUP_VERIFY_DAYS=14` and `HOLO_BACKUP_VERIFY_DATA=5%`

### Requirement: Exported variables

holo SHALL pass every key that has an effective value, as its `HOLO_*` variable, to every `docker` command and every plugin that it runs. Besides these, it SHALL pass only the variables stored with `holo env`, and never set other variable names.

#### Scenario: Defaults reach docker

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives `HOLO_DATA_DIR=/opt`, `HOLO_STACKS_DIR=/home/alice/holo`, `HOLO_BACKUP_DIR=/home/alice/holo-backups`, `HOLO_BACKUP_KEEP_LOCAL=1`, `HOLO_BACKUP_KEEP_REMOTE=14`, `HOLO_BACKUP_VERIFY_DAYS=7`, `HOLO_BACKUP_VERIFY_DATA=rotate/20`, `HOLO_DOCKER_NETWORK=holo`, `HOLO_TUNNEL_NETWORK=holo_tunnel`, `HOLO_DIRECT_NETWORK=holo_direct`, `HOLO_DOCKFLARE_PUBLIC_GROUP=public-default-bypass`, `HOLO_DOCKFLARE_PRIVATE_GROUP=authenticated-default`, and `HOLO_TEMPLATE_REPOS=l3uddz/holo-templates`, and no variable for an unset key

#### Scenario: Nothing stored

- **GIVEN** an empty config file and no `env.toml`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives no variable that holo added other than `HOLO_*` variables

### Requirement: Keys with defaults

Only `data_dir` (`/opt`), `stacks_dir`, `backup_dir`, `backup_keep_local` (`1`), `backup_keep_remote` (`14`), `backup_verify_days` (`7`), `backup_verify_data` (`rotate/20`), `docker_network` (`holo`), `template_repos` (`l3uddz/holo-templates`) and the ingress keys SHALL have defaults.

#### Scenario: Backup retention defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get backup_keep_local` and `holo config get backup_keep_remote`
- **THEN** stdout is `1` and `14`, and `holo config get backup_remote` fails with an error that `backup_remote` is not set

#### Scenario: Backup verification defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get backup_verify_days` and `holo config get backup_verify_data`
- **THEN** stdout is `7` and `rotate/20`

## ADDED Requirements

### Requirement: Scheduled backup verification preferences

`backup_verify_days` (`HOLO_BACKUP_VERIFY_DAYS`) SHALL be a whole number from `0` to `365` (default `7`), where `0` disables automatic scheduled verification. `backup_verify_data` (`HOLO_BACKUP_VERIFY_DATA`, default `rotate/20`) SHALL accept `off`, `all`, `rotate/<t>` (`2` to `256`), a percentage `<p>%` above `0` and at most `100`, or a positive size target `<n><K|M|G|T>` within signed 64-bit bytes.

#### Scenario: Valid verification modes

- **WHEN** the user sets `backup_verify_data` to `off`, `all`, `rotate/12`, `5%`, `2.5%`, `100%`, `500M`, or `2G`
- **THEN** `holo config set` accepts and saves each value

#### Scenario: Invalid verification interval

- **WHEN** the user runs `holo config set backup_verify_days 366`, `holo config set backup_verify_days -- -1`, or `holo config set backup_verify_days weekly`
- **THEN** holo fails naming the valid range (`0 to 365`) and leaves the file unchanged

#### Scenario: Invalid verification data mode

- **WHEN** the user runs `holo config set backup_verify_data` with `0%`, `101%`, `rotate/1`, `rotate/257`, `0M`, `500MiB`, or `5`
- **THEN** holo fails naming the accepted forms and leaves the file unchanged
