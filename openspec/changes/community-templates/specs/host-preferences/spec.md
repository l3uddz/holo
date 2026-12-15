## MODIFIED Requirements

### Requirement: Supported keys

holo SHALL support only the keys `data_dir`, `stacks_dir`, `backup_dir`, `backup_remote`, `backup_keep_local`, `backup_keep_remote`, `backup_min_free`, `backup_notify`, `docker_network`, `public_domain`, `public_ip`, `lan_ip`, `hostname`, `timezone`, `user`, `uid`, `gid`, `docker_gid`, `tunnel_network`, `direct_network`, `dockflare_public_group`, `dockflare_private_group`, `autoheal_label`, and `template_repos`, and export each as `HOLO_` plus the key in upper case (`HOLO_DATA_DIR`).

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

### Requirement: Keys with defaults

Only `data_dir` (`/opt`), `stacks_dir`, `backup_dir`, `backup_keep_local` (`1`), `backup_keep_remote` (`14`), `docker_network` (`holo`), `template_repos` (`l3uddz/holo-templates`) and the ingress keys SHALL have defaults.

#### Scenario: Backup retention defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get backup_keep_local` and `holo config get backup_keep_remote`
- **THEN** stdout is `1` and `14`, and `holo config get backup_remote` fails with an error that `backup_remote` is not set

### Requirement: Exported variables

holo SHALL pass every key that has an effective value, as its `HOLO_*` variable, to every `docker` command and every plugin that it runs. Besides these, it SHALL pass only the variables stored with `holo env`, and never set other variable names.

#### Scenario: Defaults reach docker

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives `HOLO_DATA_DIR=/opt`, `HOLO_STACKS_DIR=/home/alice/holo`, `HOLO_BACKUP_DIR=/home/alice/holo-backups`, `HOLO_BACKUP_KEEP_LOCAL=1`, `HOLO_BACKUP_KEEP_REMOTE=14`, `HOLO_DOCKER_NETWORK=holo`, `HOLO_TUNNEL_NETWORK=holo_tunnel`, `HOLO_DIRECT_NETWORK=holo_direct`, `HOLO_DOCKFLARE_PUBLIC_GROUP=public-default-bypass`, `HOLO_DOCKFLARE_PRIVATE_GROUP=authenticated-default`, and `HOLO_TEMPLATE_REPOS=l3uddz/holo-templates`, and no variable for an unset key

#### Scenario: Nothing stored

- **GIVEN** an empty config file and no `env.toml`
- **WHEN** holo runs `docker`
- **THEN** `docker` receives no variable that holo added other than `HOLO_*` variables

## ADDED Requirements

### Requirement: Template repositories preference

`template_repos` (`HOLO_TEMPLATE_REPOS`) SHALL be one or more GitHub repositories, each `<owner>/<repo>`, separated by commas without spaces. Its default SHALL be `l3uddz/holo-templates`. A value SHALL replace the whole list, so a user who adds a repository names the ones to keep too. holo SHALL refuse a part that is not `<owner>/<repo>`, a name longer than 140 characters, and a repository that the list names twice, without regard to ASCII case.

#### Scenario: Default

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get template_repos`
- **THEN** stdout is `l3uddz/holo-templates`

#### Scenario: Add a repository

- **WHEN** the user runs `holo config set template_repos l3uddz/holo-templates,example/templates`
- **THEN** `holo config get template_repos` prints that value

#### Scenario: Invalid repository

- **WHEN** the user runs `holo config set template_repos https://github.com/example/templates`
- **THEN** holo fails with an error that each repository must be `owner/name`, and leaves the file unchanged
