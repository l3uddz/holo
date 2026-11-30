## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support exactly the keys `data_dir`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, and `autoheal_label`, and SHALL export each as `HOLO_` plus the key in upper case, such as `HOLO_DATA_DIR`. Only `data_dir` (`/opt`), `docker_network` (`holo`) and the ingress preferences SHALL have defaults.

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

### Requirement: Autoheal preference

`autoheal_label` SHALL name the label that holo adds for autoheal, with no default. Its value SHALL start with a letter or digit and hold only letters, digits, `_`, `.` and `-`. holo SHALL refuse the value `all`, which autoheal reads as "every container".

#### Scenario: Set the label name

- **WHEN** the user runs `holo config set autoheal_label autoheal`
- **THEN** `holo config get autoheal_label` prints `autoheal`, and `docker` gets `HOLO_AUTOHEAL_LABEL=autoheal`

#### Scenario: Refused values

- **WHEN** the user runs `holo config set autoheal_label all`, or a value with `=` or a space
- **THEN** holo fails with an error that names `autoheal_label`, and saves nothing
