# Spec Delta

## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support exactly the keys `data_dir`, `stacks_dir`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, and `autoheal_label`, and SHALL export each as `HOLO_` plus the key in upper case, such as `HOLO_DATA_DIR`. Only `data_dir` (`/opt`), `stacks_dir`, `docker_network` (`holo`) and the ingress preferences SHALL have defaults.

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

### Requirement: Value validation

Every value SHALL be non-empty and free of whitespace. `data_dir` and `stacks_dir` SHALL each be an absolute path that is not `/` and has no `..` part. `docker_network`, `tunnel_network`, and `direct_network` SHALL start with a letter or digit, then use only letters, digits, `_`, `.`, and `-`. `public_ip` and `lan_ip` SHALL be IPv4 or IPv6 addresses. `public_domain` and `hostname` SHALL be DNS labels joined by `.`. `uid`, `gid`, and `docker_gid` SHALL be unsigned 32-bit numbers.

#### Scenario: Invalid value

- **WHEN** the user runs `holo config set public_ip nope`
- **THEN** holo fails with `public_ip must be an IP address` and leaves the file unchanged

#### Scenario: Invalid value in the file

- **GIVEN** the file holds `data_dir = "relative"`
- **WHEN** holo loads the file
- **THEN** it fails with an error that `data_dir` must be an absolute path

#### Scenario: Invalid tunnel network

- **WHEN** the user runs `holo config set tunnel_network -tunnel`
- **THEN** holo fails with an error that `tunnel_network` must start with a letter or digit

#### Scenario: Invalid Docker GID

- **WHEN** the user runs `holo config set docker_gid docker`
- **THEN** holo fails with an error that `docker_gid` must be a number, and leaves the file unchanged

#### Scenario: Relative stacks home

- **WHEN** the user runs `holo config set stacks_dir stacks`
- **THEN** holo fails with an error that `stacks_dir` must be an absolute path, and leaves the file unchanged

### Requirement: Exported variables

holo SHALL pass every key that has an effective value, as its `HOLO_*` variable, to every `docker` command and every plugin that it runs. Besides these, it SHALL pass only the variables stored with `holo env`, and never set other variable names.

#### Scenario: Defaults reach docker

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives `HOLO_DATA_DIR=/opt`, `HOLO_STACKS_DIR=/home/alice/holo`, `HOLO_DOCKER_NETWORK=holo`, `HOLO_TUNNEL_NETWORK=holo_tunnel`, `HOLO_DIRECT_NETWORK=holo_direct`, `HOLO_DOCKFLARE_PUBLIC_GROUP=public-default-bypass`, and `HOLO_DOCKFLARE_PRIVATE_GROUP=authenticated-default`, and no variable for an unset key

#### Scenario: Nothing stored

- **GIVEN** an empty config file and no `env.toml`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives no variable that holo added other than `HOLO_*` variables

## ADDED Requirements

### Requirement: Stacks home

`stacks_dir` SHALL name the folder in which `holo stack new` creates stacks. Its default SHALL be `holo` inside the home folder that `HOME` names when holo starts, as an absolute path. When `HOME` is unset or empty, `stacks_dir` SHALL have no default. `stacks_dir` SHALL change nothing about registered stacks or where other commands look for a stack.

#### Scenario: Default from HOME

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** the user runs `holo config list`
- **THEN** the `stacks_dir` line shows `/home/alice/holo (default)`

#### Scenario: No home folder

- **GIVEN** an empty config file, `HOLO_CONFIG` set, and `HOME` unset
- **WHEN** the user runs `holo config get stacks_dir`
- **THEN** holo fails because the key has no value
