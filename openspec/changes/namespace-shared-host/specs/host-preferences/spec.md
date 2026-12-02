## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only the keys `data_dir`, `stacks_dir`, `backup_dir`, `backup_remote`, `backup_keep_local`, `backup_keep_remote`, `backup_min_free`, `backup_notify`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, `autoheal_label`, and `namespace`, and export each as `HOLO_` plus the key in upper case (`HOLO_DATA_DIR`).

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

#### Scenario: Namespace

- **WHEN** the user runs `holo config set namespace bob`
- **THEN** `holo config get namespace` prints `bob`, and `docker` and plugins get `HOLO_NAMESPACE=bob`

### Requirement: Value validation

Every value SHALL be non-empty and free of whitespace. `data_dir`, `stacks_dir`, and `backup_dir` SHALL each be an absolute path that is not `/` and has no `..` part. `docker_network`, `tunnel_network`, and `direct_network` SHALL start with a letter or digit, then use only letters, digits, `_`, `.`, and `-`. `public_ip` and `lan_ip` SHALL be IPv4 or IPv6 addresses. `namespace` SHALL be 1 to 32 characters of `a` to `z`, `0` to `9` and `-`, and SHALL start and end with a letter or digit.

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

#### Scenario: Relative stacks home

- **WHEN** the user runs `holo config set stacks_dir stacks`
- **THEN** holo fails with an error that `stacks_dir` must be an absolute path, and leaves the file unchanged

#### Scenario: Invalid namespace

- **WHEN** the user runs `holo config set namespace Bob`, `holo config set namespace bob-`, or `holo config set namespace bob_1`
- **THEN** holo fails with an error that `namespace` must use only `a` to `z`, `0` to `9` and `-`, and start and end with a letter or digit, and leaves the file unchanged

### Requirement: Keys with defaults

Only `data_dir` (`/opt`), `stacks_dir`, `backup_dir`, `backup_keep_local` (`1`), `backup_keep_remote` (`14`), `docker_network` (`holo`) and the ingress keys SHALL have defaults. When `namespace` is set, the defaults of `data_dir`, `docker_network`, `tunnel_network` and `direct_network` SHALL follow the namespace, as the shared-host capability gives them. `namespace` SHALL have no default.

#### Scenario: Backup retention defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get backup_keep_local` and `holo config get backup_keep_remote`
- **THEN** stdout is `1` and `14`, and `holo config get backup_remote` fails with an error that `backup_remote` is not set

#### Scenario: No namespace by default

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get namespace`
- **THEN** holo fails with an error that `namespace` is not set, and `docker` receives no `HOLO_NAMESPACE`
