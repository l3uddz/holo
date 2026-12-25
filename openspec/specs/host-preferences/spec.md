# host-preferences Specification

## Purpose

Define the host preferences that `holo config` stores and that holo exports as `HOLO_*` variables, so that Compose files, stack `.env` files, and plugins can use host-specific values without hard-coding them.

## Requirements

### Requirement: Config file location

holo SHALL keep its preferences in a TOML file at `$HOLO_CONFIG` when that variable is set and not empty, otherwise at `$XDG_CONFIG_HOME/holo/config.toml` when `XDG_CONFIG_HOME` is set and absolute, otherwise at `$HOME/.config/holo/config.toml`. A missing file SHALL be an empty configuration. When the file is a link to a missing target, holo SHALL fail when it loads preferences. When none of these variables is set, holo SHALL fail with an error that says to set `HOLO_CONFIG` or `HOME`.

#### Scenario: Config file links to a missing target

- **GIVEN** the config file is a link to a missing target
- **WHEN** the user runs a command that loads preferences
- **THEN** holo exits with code 1 and reports `<path> is a link to a missing target, so holo cannot read it; mount its target or remove the link`

#### Scenario: Override with HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=/tmp/holo.toml`
- **WHEN** the user runs `holo config path`
- **THEN** stdout is `/tmp/holo.toml`

#### Scenario: Relative HOLO_CONFIG

- **GIVEN** `HOLO_CONFIG=holo.toml`
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo saves the file as `holo.toml` in the current directory

#### Scenario: Relative XDG_CONFIG_HOME is ignored

- **GIVEN** `HOLO_CONFIG` is unset, `XDG_CONFIG_HOME` is `relative/config`, and `HOME` is `/home/alice`
- **WHEN** the user runs `holo config path`
- **THEN** stdout is `/home/alice/.config/holo/config.toml`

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

### Requirement: Value validation

Every value SHALL be non-empty and free of whitespace and NUL characters. `data_dir`, `stacks_dir`, and `backup_dir` SHALL each be an absolute path that is not `/` and has no `..` part. `docker_network`, `tunnel_network`, and `direct_network` SHALL start with a letter or digit, then use only letters, digits, `_`, `.`, and `-`. `public_ip` and `lan_ip` SHALL be IPv4 or IPv6 addresses.

#### Scenario: Invalid value

- **WHEN** the user runs `holo config set public_ip nope`
- **THEN** holo fails with `public_ip must be an IP address` and leaves the file unchanged

#### Scenario: Invalid value in the file

- **GIVEN** the file holds `data_dir = "relative"`
- **WHEN** holo loads the file
- **THEN** it fails with an error that `data_dir` must be an absolute path

#### Scenario: Value containing a NUL byte

- **GIVEN** `config.toml` holds a preference value containing a NUL character (`\0`)
- **WHEN** holo loads the configuration or validates the value
- **THEN** holo rejects the value before exporting environment variables or running commands

#### Scenario: Invalid tunnel network

- **WHEN** the user runs `holo config set tunnel_network -tunnel`
- **THEN** holo fails with an error that `tunnel_network` must start with a letter or digit

#### Scenario: Relative stacks home

- **WHEN** the user runs `holo config set stacks_dir stacks`
- **THEN** holo fails with an error that `stacks_dir` must be an absolute path, and leaves the file unchanged

### Requirement: Domain and ID validation

`public_domain` SHALL be lower-case DNS labels joined by `.`. `hostname` SHALL be DNS labels joined by `.` and SHALL accept upper-case letters. `uid`, `gid`, and `docker_gid` SHALL contain only ASCII digits and fit in an unsigned 32-bit integer, and SHALL not be `4294967295`, which Linux reads as "leave the owner unchanged".

#### Scenario: Invalid Docker GID

- **WHEN** the user runs `holo config set docker_gid docker`
- **THEN** holo fails with an error that `docker_gid` must be a number, and leaves the file unchanged

#### Scenario: Upper-case public domain

- **WHEN** the user runs `holo config set public_domain Example.com`
- **THEN** holo fails with `public_domain must be in lower case` and leaves the file unchanged

#### Scenario: ID with a leading plus sign

- **WHEN** the user runs `holo config set uid +1000`, or sets `gid` or `docker_gid` to the same value
- **THEN** holo fails with an error that the key must use digits `0` to `9` only, and leaves the file unchanged

#### Scenario: ID that means no change

- **WHEN** the user runs `holo config set uid 4294967295`, or sets `gid` or `docker_gid` to the same value
- **THEN** holo fails with `uid must be a number from 0 to 4294967294 written with digits 0 to 9 only`, and leaves the file unchanged

### Requirement: Integer values

The file SHALL accept a TOML string or a TOML integer for a preference, and holo SHALL check an integer as its decimal text. Any other TOML type SHALL be an error.

#### Scenario: Integer in the file

- **GIVEN** the file holds `uid = 1000` as a TOML integer
- **WHEN** holo loads the file
- **THEN** it reads `uid` as `1000`

### Requirement: List preferences

`holo config` and `holo config list` SHALL print one line for each key on stdout, with the key, its variable, and its effective value. A default value SHALL be marked `(default)`, a value from the environment `(from HOLO_<KEY>)`, and a key without a value `(unset)`.

#### Scenario: Override shown in the list

- **GIVEN** `HOLO_HOSTNAME=server-2` in the environment
- **WHEN** the user runs `holo config`
- **THEN** the `hostname` line shows `server-2 (from HOLO_HOSTNAME)`

### Requirement: Read and change preferences

`holo config get <key>` SHALL print the effective value, and SHALL fail when the key has no value. `holo config set <key> <value>` SHALL check and save the value. `holo config unset <key>` SHALL remove the key from the file, so its default applies again. `holo config path` SHALL print the file path. `set` and `unset` SHALL keep the registered stacks in the file.

#### Scenario: Set, get, and unset

- **WHEN** the user runs `holo config set lan_ip 192.0.2.10`, then `holo config get lan_ip`
- **THEN** stdout is `192.0.2.10`
- **AND** after `holo config unset lan_ip`, `holo config get lan_ip` fails with an error that `lan_ip` is not set

### Requirement: Environment overrides

A `HOLO_<KEY>` variable that is set and not empty SHALL override the file and the default for that key everywhere, also where holo itself uses `data_dir` and `docker_network`. An empty variable SHALL NOT override anything. An invalid override SHALL be an error. holo SHALL never save an override to the file.

#### Scenario: One-off override

- **GIVEN** the file sets `public_domain` to `example.com`
- **WHEN** the user runs `HOLO_PUBLIC_DOMAIN=test.example holo docker config`
- **THEN** `docker` receives `HOLO_PUBLIC_DOMAIN=test.example`
- **AND** the file still holds `example.com`

#### Scenario: Override of the data directory

- **GIVEN** `HOLO_DATA_DIR=/srv/data`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates missing bind-mount paths under `/srv/data`, not under the file's value

### Requirement: Warn about an active override

When `holo config set` or `holo config unset` changes a key that a `HOLO_*` variable overrides, holo SHALL save the change and warn that the variable overrides the file.

#### Scenario: Set an overridden key

- **GIVEN** `HOLO_HOSTNAME=server-2` in the environment
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo saves `server-1` and warns that `HOLO_HOSTNAME` overrides the file

### Requirement: Safe saves

holo SHALL save the config file atomically: it SHALL write a new temporary file next to it, named `.<file name>.<pid>.<n>.tmp`, that it creates so that it never opens an existing file or follows a link, sync it to disk, rename it over the config file, and sync the file's directory to disk. It SHALL create the file's directory when it is missing. No temporary file SHALL remain after a save, also after a failed one.

#### Scenario: First save

- **GIVEN** no config file and no config directory
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo creates the directory and the file, syncs the directory after the rename, and the file holds `hostname = "server-1"`

#### Scenario: Config file is a link

- **GIVEN** the config file is a link to another file
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo replaces the link with a regular file that holds the change, and the link's target is unchanged

#### Scenario: Link at the old temporary path

- **GIVEN** `config.toml.tmp` next to the config file is a link to another file
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo saves the config file, and the linked file is unchanged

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

### Requirement: Ingress preferences

`tunnel_network` SHALL set the prefix for per-stack tunnel networks (`<tunnel_network>_<stack>`) and SHALL default to `holo_tunnel`. `dockflare_public_group` SHALL name the Dockflare Access group for public routes and SHALL default to `public-default-bypass`. `dockflare_private_group` SHALL name the group for private routes and SHALL default to `authenticated-default`. The group defaults are Dockflare's built-in policies.

#### Scenario: Custom private group

- **WHEN** the user runs `holo config set dockflare_private_group authenticated-sso`, then `holo config get dockflare_private_group`
- **THEN** stdout is `authenticated-sso`

#### Scenario: Ingress defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get tunnel_network`
- **THEN** stdout is `holo_tunnel`

### Requirement: Direct network preference

`direct_network` SHALL set the prefix for per-stack direct networks (`<direct_network>_<stack>`) and SHALL default to `holo_direct`.

#### Scenario: Direct network default

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get direct_network`
- **THEN** stdout is `holo_direct`

### Requirement: Changes run one at a time

`holo config`, `holo env`, and `holo stack` SHALL take an exclusive lock next to the config file before changing it or `env.toml`. Under the lock, holo SHALL reread the file, apply and save the change, then release the lock. If the lock is held, holo SHALL log at `info` that it waits, with the path of the file it changes, and wait. An operation with no change SHALL write no file. Read-only commands and `holo restore` SHALL take no preference lock.

#### Scenario: Concurrent preference changes

- **GIVEN** a config file
- **WHEN** ten `holo config set` commands with ten different keys run at the same time
- **THEN** each succeeds, and the config file holds all ten values

#### Scenario: Waiting for the lock

- **GIVEN** another process holds the lock
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo logs at `info` that it waits for another holo command to finish changing the config file, and saves the change once the lock is free

#### Scenario: Change made after the command started

- **GIVEN** a `holo config set hostname server-1` that has loaded the config file and waits for the lock
- **WHEN** another command saves `timezone = "Europe/London"` and releases the lock
- **THEN** the config file holds both `hostname` and `timezone`

#### Scenario: Nothing to change

- **GIVEN** no config file
- **WHEN** the user runs `holo config unset hostname`
- **THEN** holo says that `hostname` was not set, and creates no config file

#### Scenario: Readers do not wait

- **GIVEN** another process holds the lock
- **WHEN** the user runs `holo config get data_dir`, `holo env list` or `holo stack ls`
- **THEN** the command finishes at once

### Requirement: The lock file

The lock file SHALL be `.<config file name>.lock` in the config file's directory, for example `.config.toml.lock`. holo SHALL create it with mode 0600 when it is missing, SHALL follow no link to it, and SHALL never remove it.

#### Scenario: Lock file

- **WHEN** the user runs `holo config set hostname server-1` for a config file `config.toml`
- **THEN** `.config.toml.lock` exists next to it with mode 0600, and stays after the command

#### Scenario: Lock file is a link

- **GIVEN** `.config.toml.lock` is a link
- **WHEN** the user runs `holo config set hostname server-1`
- **THEN** holo fails with an error that names the lock file, and changes neither the config file nor the link's target

### Requirement: Autoheal preference

`autoheal_label` SHALL name the label that holo adds for autoheal, with no default. Its value SHALL start with a letter or digit and hold only letters, digits, `_`, `.` and `-`. holo SHALL refuse the value `all`, which autoheal reads as "every container". holo SHALL refuse values that start with `holo.`, which it uses for its own labels.

#### Scenario: Set the label name

- **WHEN** the user runs `holo config set autoheal_label autoheal`
- **THEN** `holo config get autoheal_label` prints `autoheal`, and `docker` gets `HOLO_AUTOHEAL_LABEL=autoheal`

#### Scenario: Refused values

- **WHEN** the user runs `holo config set autoheal_label all`, or sets a value that starts with `holo.` or contains `=` or a space
- **THEN** holo fails with an error that names `autoheal_label`, and saves nothing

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

### Requirement: Backup folder

`backup_dir` (`HOLO_BACKUP_DIR`) SHALL name the folder whose `repo` subdirectory holds the local Restic backup repository when `backup_keep_local` is at least `1`. Its default SHALL be `holo-backups` inside the home folder named by `HOME`, as an absolute path. When `HOME` is unset or empty, `backup_dir` SHALL have no default, and local backup or restore commands SHALL fail and say to set it.

#### Scenario: Default from HOME

- **GIVEN** an empty config file and `HOME=/home/alice`
- **WHEN** the user runs `holo config get backup_dir`
- **THEN** stdout is `/home/alice/holo-backups`

#### Scenario: Set by the user

- **WHEN** the user runs `holo config set backup_dir /srv/backups`
- **THEN** local backups use the Restic repository at `/srv/backups/repo`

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

### Requirement: Backup remote preference

`backup_remote` SHALL name an rclone remote and an optional path in it, as `<remote>:` or `<remote>:<path>`. The remote name SHALL start with a letter or digit and use only letters, digits, `_`, `.` and `-`. The path SHALL be relative and have no `..` part. holo SHALL not check that the remote exists when the value is set.

#### Scenario: Remote set

- **WHEN** the user runs `holo config set backup_remote holo_backup:`
- **THEN** `holo config get backup_remote` prints `holo_backup:`, and plugins get `HOLO_BACKUP_REMOTE=holo_backup:`

#### Scenario: Remote with a path

- **WHEN** the user runs `holo config set backup_remote holo_backup:servers`
- **THEN** holo saves the value

#### Scenario: Not a remote

- **WHEN** the user runs `holo config set backup_remote /srv/copy` or `holo config set backup_remote holo_backup:../other`
- **THEN** holo fails with an error that `backup_remote` must be an rclone remote such as `name:` or `name:path`, and leaves the file unchanged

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
