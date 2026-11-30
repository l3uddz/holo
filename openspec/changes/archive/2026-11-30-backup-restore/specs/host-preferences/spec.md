## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only the keys `data_dir`, `stacks_dir`, `backup_dir`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, and `autoheal_label`, and export each as `HOLO_` plus the key in upper case (`HOLO_DATA_DIR`). Only `data_dir` (`/opt`), `stacks_dir`, `backup_dir`, `docker_network` (`holo`) and the ingress keys SHALL have defaults.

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

### Requirement: Exported variables

holo SHALL pass every key that has an effective value, as its `HOLO_*` variable, to every `docker` command and every plugin that it runs. Besides these, it SHALL pass only the variables stored with `holo env`, and never set other variable names.

#### Scenario: Defaults reach docker

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives `HOLO_DATA_DIR=/opt`, `HOLO_STACKS_DIR=/home/alice/holo`, `HOLO_BACKUP_DIR=/home/alice/holo-backups`, `HOLO_DOCKER_NETWORK=holo`, `HOLO_TUNNEL_NETWORK=holo_tunnel`, `HOLO_DIRECT_NETWORK=holo_direct`, `HOLO_DOCKFLARE_PUBLIC_GROUP=public-default-bypass`, and `HOLO_DOCKFLARE_PRIVATE_GROUP=authenticated-default`, and no variable for an unset key

#### Scenario: Nothing stored

- **GIVEN** an empty config file and no `env.toml`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives no variable that holo added other than `HOLO_*` variables

## ADDED Requirements

### Requirement: Backup folder

`backup_dir` SHALL name the folder in which `holo backup create` writes its runs and in which `holo restore` and `holo backup ls` look for them. Its default SHALL be `holo-backups` inside the home folder that `HOME` names when holo starts, as an absolute path. When `HOME` is unset or empty, `backup_dir` SHALL have no default, and `holo backup` SHALL fail and say to set it.

#### Scenario: Default from HOME

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** the user runs `holo config get backup_dir`
- **THEN** stdout is `/home/alice/holo-backups`

#### Scenario: Set by the user

- **WHEN** the user runs `holo config set backup_dir /srv/backups`
- **THEN** `holo backup create` writes its runs in `/srv/backups`
