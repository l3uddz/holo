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
