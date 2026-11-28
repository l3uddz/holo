# Spec Delta

## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support exactly the keys `data_dir`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `tunnel_network`, `dockflare_public_group`, and `dockflare_private_group`. It SHALL export each key as `HOLO_` plus the key in upper case, such as `HOLO_DATA_DIR`. `data_dir` SHALL default to `/opt` and `docker_network` to `holo`. The other keys SHALL have no default, except the ingress preferences.

#### Scenario: Defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get data_dir`
- **THEN** stdout is `/opt`

#### Scenario: Unknown key

- **WHEN** the user runs `holo config set nope x`, or the file holds the key `nope`
- **THEN** holo fails and names the unknown key

### Requirement: Value validation

Every value SHALL be non-empty and free of whitespace. `data_dir` SHALL be an absolute path that is not `/` and has no `..` part. `docker_network` and `tunnel_network` SHALL start with a letter or digit, then use only letters, digits, `_`, `.`, and `-`. `public_ip` and `lan_ip` SHALL be IPv4 or IPv6 addresses. `public_domain` and `hostname` SHALL be DNS labels joined by `.`. `uid` and `gid` SHALL be unsigned 32-bit numbers.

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

### Requirement: Exported variables

holo SHALL pass every key that has an effective value, as its `HOLO_*` variable, to every `docker` command and every plugin that it runs. It SHALL add only `HOLO_*` variables and never set other variable names.

#### Scenario: Defaults reach docker

- **GIVEN** an empty config file
- **WHEN** holo runs `docker`
- **THEN** `docker` receives `HOLO_DATA_DIR=/opt`, `HOLO_DOCKER_NETWORK=holo`, `HOLO_TUNNEL_NETWORK=holo_tunnel`, `HOLO_DOCKFLARE_PUBLIC_GROUP=public-default-bypass`, and `HOLO_DOCKFLARE_PRIVATE_GROUP=authenticated-default`, and no variable for an unset key

## ADDED Requirements

### Requirement: Ingress preferences

`tunnel_network` SHALL name the Docker network that tunnel services and cloudflared share, and SHALL default to `holo_tunnel`. `dockflare_public_group` SHALL name the Dockflare Access group for public routes and SHALL default to `public-default-bypass`. `dockflare_private_group` SHALL name the group for private routes and SHALL default to `authenticated-default`. The group defaults are Dockflare's built-in policies.

#### Scenario: Custom private group

- **WHEN** the user runs `holo config set dockflare_private_group authenticated-sso`, then `holo config get dockflare_private_group`
- **THEN** stdout is `authenticated-sso`

#### Scenario: Ingress defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get tunnel_network`
- **THEN** stdout is `holo_tunnel`
