# Spec Delta

## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only the keys `data_dir`, `stacks_dir`, `backup_dir`, `backup_remote`, `backup_keep_local`, `backup_keep_remote`, `backup_min_free`, `backup_notify`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, and `autoheal_label`, and export each as `HOLO_` plus the key in upper case (`HOLO_DATA_DIR`).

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

### Requirement: Minimum free space preference

`backup_min_free` (`HOLO_BACKUP_MIN_FREE`) SHALL have no default. It SHALL take a whole number of bytes, or a whole number followed by `K`, `M`, `G` or `T`, each with an optional `iB`, in binary units, up to the largest 64-bit byte count. `0` SHALL mean no minimum. holo SHALL refuse any other value and name the accepted forms.

#### Scenario: Size with a unit

- **WHEN** the user runs `holo config set backup_min_free 100G`
- **THEN** `holo config get backup_min_free` prints `100G`

#### Scenario: Invalid size

- **WHEN** the user runs `holo config set backup_min_free lots`, `1.5G` or `16777216T`
- **THEN** holo fails, names the accepted forms, and changes no file

### Requirement: Notification preference

`backup_notify` (`HOLO_BACKUP_NOTIFY`) SHALL have no default, and SHALL take only `pushover`.

#### Scenario: Pushover

- **WHEN** the user runs `holo config set backup_notify pushover`
- **THEN** `holo config get backup_notify` prints `pushover`

#### Scenario: Unknown service

- **WHEN** the user runs `holo config set backup_notify email`
- **THEN** holo fails, says that only `pushover` is supported, and changes no file
