# Configuration

This page helps you set host preferences with `holo config`, and store key
settings such as tokens with `holo env`. For other terms, see
[Words holo uses](README.md#words-holo-uses).

A preference is a host setting, such as the folder for app data. A key
setting is a variable that only you have, such as a tunnel token. holo gives
preferences to every `docker` command and plugin that it runs, and gives key
settings only to `docker compose` commands that resolve a stack and to
plugins.

## Set preferences: `holo config`

```sh
holo config                       # list keys, variables and values
holo config set lan_ip 192.0.2.10
holo config get data_dir
holo config unset lan_ip
holo config path
```

holo stores preferences in `~/.config/holo/config.toml`. If
`$XDG_CONFIG_HOME` is set to an absolute path, holo uses it instead of
`~/.config`. If `$HOLO_CONFIG` is set, holo uses that path for the file.

holo makes sure that a value is valid when you set it. `holo config unset`
removes a key, so the key gets its default again.

The values of `data_dir`, `stacks_dir`, and `backup_dir` must be absolute
paths. Each path must name a folder below `/` and contain no `..` part.

## Preferences

| Key | Variable | Default | Meaning |
| --- | --- | --- | --- |
| `data_dir` | `HOLO_DATA_DIR` | `/opt` | Host folder for persistent app data |
| `stacks_dir` | `HOLO_STACKS_DIR` | `$HOME/holo` | Folder in which `holo stack new` creates stacks |
| `backup_dir` | `HOLO_BACKUP_DIR` | `$HOME/holo-backups` | Folder whose `repo` subdirectory holds the local Restic repository when `backup_keep_local >= 1` |
| `backup_remote` | `HOLO_BACKUP_REMOTE` | | rclone destination as `name:` or `name:path` (repository stored at `<backup_remote>/<host>/repo`) |
| `backup_keep_local` | `HOLO_BACKUP_KEEP_LOCAL` | `1` | Number of healthy runs to keep locally (0 to 1000; keep-last only; 0 requires `backup_remote` and streams directly to the remote without a local repository) |
| `backup_keep_remote` | `HOLO_BACKUP_KEEP_REMOTE` | `14` | Number of newest healthy runs to keep on the remote (0 to 1000; combined with daily/weekly/monthly GFS windows) |
| `backup_keep_daily` | `HOLO_BACKUP_KEEP_DAILY` | | Number of daily healthy runs to keep on the remote (0 to 1000; remote only, evaluated in `timezone` or UTC) |
| `backup_keep_weekly` | `HOLO_BACKUP_KEEP_WEEKLY` | | Number of ISO-weekly healthy runs to keep on the remote (0 to 1000; remote only, evaluated in `timezone` or UTC) |
| `backup_keep_monthly` | `HOLO_BACKUP_KEEP_MONTHLY` | | Number of monthly healthy runs to keep on the remote (0 to 1000; remote only, evaluated in `timezone` or UTC) |
| `backup_min_free` | `HOLO_BACKUP_MIN_FREE` | | Free space to leave in `backup_dir` after a local backup (`backup_keep_local >= 1`). Use bytes or add `K`, `M`, `G` or `T` (with optional `iB`). Use `0` for no minimum. |
| `backup_notify` | `HOLO_BACKUP_NOTIFY` | | Notification service for scheduled backups. Use `pushover` to turn it on. |
| `backup_verify_days` | `HOLO_BACKUP_VERIFY_DAYS` | `7` | Minimum calendar days between automatic scheduled repository checks (0 to 365, evaluated in `timezone` or UTC; 0 turns automatic checks off) |
| `backup_verify_data` | `HOLO_BACKUP_VERIFY_DATA` | `rotate/20` | Pack data read during scheduled repository checks: `off` (structure only), `all`, `rotate/<2..256>`, `<p>%` (above 0 up to 100), or `<n><K\|M\|G\|T>` |
| `docker_network` | `HOLO_DOCKER_NETWORK` | `holo` | Prefix for per-stack default (`<prefix>_<stack>`) and link (`<prefix>_link_<name>`) Docker networks |
| `public_domain` | `HOLO_PUBLIC_DOMAIN` | | Public DNS domain in lower case, such as `example.com` |
| `public_ip` | `HOLO_PUBLIC_IP` | | Public IP address of this host |
| `lan_ip` | `HOLO_LAN_IP` | | LAN or private-network IP address |
| `hostname` | `HOLO_HOSTNAME` | | Short name of this host |
| `timezone` | `HOLO_TIMEZONE` | | IANA time zone, such as `Europe/London` |
| `user` | `HOLO_USER` | | User that owns app data |
| `uid` | `HOLO_UID` | | User ID (UID) that containers run as |
| `gid` | `HOLO_GID` | | Group ID (GID) that containers run as |
| `docker_gid` | `HOLO_DOCKER_GID` | detected | Group ID (GID) of the Docker socket, for containers that use it |
| `tunnel_network` | `HOLO_TUNNEL_NETWORK` | `holo_tunnel` | Prefix for per-stack `--internal` tunnel networks (`<prefix>_<stack>`) |
| `direct_network` | `HOLO_DIRECT_NETWORK` | `holo_direct` | Prefix for per-stack `--internal` direct networks (`<prefix>_<stack>`) |
| `dockflare_public_group` | `HOLO_DOCKFLARE_PUBLIC_GROUP` | `public-default-bypass` | Dockflare Access group for public tunnel routes |
| `dockflare_private_group` | `HOLO_DOCKFLARE_PRIVATE_GROUP` | `authenticated-default` | Dockflare Access group for private tunnel routes |
| `autoheal_label` | `HOLO_AUTOHEAL_LABEL` | | Label that holo adds to each service for [autoheal](autoheal.md) |
| `template_repos` | `HOLO_TEMPLATE_REPOS` | `l3uddz/holo-templates` | GitHub repositories that provide community templates, in lookup order |

Use only the digits `0` to `9` for `uid`, `gid`, and `docker_gid`. Each ID
must be in the range `0` to `4294967294`. On Linux, `4294967295` means
"leave the owner unchanged", so holo refuses it.

The `autoheal_label` cannot start with `holo.` because holo reserves that
prefix for its own labels.

Set `template_repos` to a comma-separated list of GitHub repository names
in `owner/name` form, with no spaces. See
[Community templates](templates.md#add-a-repository). Setting the key replaces the whole
list, so include the repositories you want to keep. Only list repositories
you trust to provide Compose files that you deploy on this host.

`docker_network`, `tunnel_network`, and `direct_network` must all be distinct.
See [Networks](networks.md).

## Use a preference in a stack

Every `docker` command and plugin that holo runs gets the preferences as the
variables in the table. A Compose file or the `.env` file of a stack can use
them. For example, write `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}` in `.env`, or
`${HOLO_DATA_DIR}/redis:/data` in a volume.

## Change a preference for one run

If a variable is set and not empty in your shell environment, it wins over
the configuration file. This applies when holo itself reads `data_dir` too.
For example, this command uses another domain for one run:

```sh
HOLO_PUBLIC_DOMAIN=test.example holo docker config
```

`holo config` shows such a value as `(from HOLO_...)`.

## Store key settings: `holo env`

Some services and features need values that only you have, such as a tunnel
token or `RESTIC_PASSWORD` for backups. Store them with `holo env` instead of
editing files:

```sh
holo env set TUNNEL_TOKEN            # asks for the value and does not show it
printf '%s' "$TOKEN" | holo env set TUNNEL_TOKEN   # or reads it from stdin
holo env                             # list names with masked values
holo env get TUNNEL_TOKEN            # print one value in full
holo env unset TUNNEL_TOKEN
holo env path
```

Do not give a secret on the command line, as in
`holo env set NAME VALUE`. The shell history keeps it.

### Where the values live

holo stores the values in `env.toml`, next to the configuration file, with
mode 0600 (readable and writable by your user only). holo warns when other
users can read the file.

### Names

A name applies to the whole host: one value for every stack. A name uses
uppercase letters, digits, and `_`. holo refuses names that change holo,
Docker, or how programs start:

- Names that start with `HOLO_` (use `holo config` for these), `COMPOSE_`,
  `DOCKER_`, `BUILDKIT_`, `LC_`, or `LD_`.
- `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG`,
  `TERM`, `BASH_ENV`, and `ENV`.

### Masked values

Outside `holo env get`, holo shows a value masked. It shows the first and
last characters with eight `*` between them, such as `a********z`. A value
of eight characters or fewer shows as `********`.

holo masks values in its own output only. `docker` commands such as `up`
print their own output, and plugins get the full values.

### Use a key setting in a stack

Every `docker compose` command that resolves a stack and every plugin gets
the key settings. Plain `docker` commands (`ps`, `logs`, `restart`, `exec`,
`network`, `image`, `login`, `inspect`, and backup helpers) and template
checks get only `HOLO_*` preferences. A Compose file can read a value and
stop with a hint when it is missing:
`${TUNNEL_TOKEN:?run holo env set TUNNEL_TOKEN}`.

If a variable is set and not empty in the environment of holo, it wins over
`env.toml`. For example, `TUNNEL_TOKEN=other holo docker config` uses
another value for one run.

### The stack's `.env` file

A stack can keep its `.env` file for extra variables. A key setting from
`holo env` wins over the same name in `.env`, because Compose prefers
variables from its environment. A stack keeps its `.env` value for a name
that neither `holo env` nor the shell environment sets.

## Changes run one at a time

Changes made by `holo config`, `holo env`, and `holo stack` run one at a
time. These commands take a lock on `.config.toml.lock` next to
the configuration file. A command that must wait for another one says so.

`holo restore` does not take this lock. While a restore runs, wait for it to
finish before you change preferences.

## The GID of the Docker socket

The Docker socket is the local file that Docker listens on. While
`docker_gid` is unset, holo detects its group ID. `holo docker up`,
`config`, and `down` run `docker context inspect` to find the socket that
`docker` uses. If that socket is `/var/run/docker.sock`, owned by root with
group read and write permissions, holo gives its GID to `docker` as
`HOLO_DOCKER_GID`. This is the usual rootful setup. A container such as the
Dockflare socket proxy can then open the socket through that group without
running as root.

holo detects nothing in these setups: rootless Docker, Docker Desktop, a
remote daemon (background service), or another socket path. holo does not
support them automatically. In these setups, set `docker_gid` to the GID
that the container sees on the mounted socket.

With user-namespace remapping, Docker maps the user and group IDs of a
container to other IDs on the host. holo still detects the GID of the
socket on the host, because the socket looks like the usual one. holo
cannot tell how Docker maps IDs inside a container. The socket proxy may
then fail to open the socket, and `docker_gid` does not change that. holo
does not support this setup.

The socket proxy of each template mounts `/var/run/docker.sock` from the
host. If Docker listens on another socket, `docker_gid` is not enough: also
mount that socket in the proxy with a
[local override](services.md#local-overrides). For example, for the
service `dockflare`, put this in `dockflare/compose.local.yml`:

```yaml
services:
  dockflare-socket-proxy:
    volumes:
      - type: "bind"
        source: "/run/user/1000/docker.sock"
        target: "/var/run/docker.sock"
        read_only: true
```

Compose replaces the template's mount, because both use the same path in
the container. Then run `holo docker up` again. holo does not test these
setups.

Only the `docker` commands of holo get the detected value. Plugins see
`HOLO_DOCKER_GID` only when `docker_gid` is set.

## If something goes wrong

- If `config.toml` or `env.toml` links to a missing target, mount the filesystem that holds the target or remove the link.
- If Compose stops with `run holo config set docker_gid <gid>`, holo did
  not detect the GID of the socket. Set `docker_gid` as described in
  [The GID of the Docker socket](#the-gid-of-the-docker-socket).
- If a socket proxy cannot reach Docker on a host where Docker listens on
  another socket, mount that socket in the proxy as described in
  [The GID of the Docker socket](#the-gid-of-the-docker-socket).
- If Compose stops with a hint such as `run holo config set uid <uid>`, set
  that preference.
- If `holo env set` refuses a name, the name is reserved. See
  [Names](#names).
- If holo warns that other users can read `env.toml`, run the
  `chmod 600` command that the warning names.
- If holo warns that an environment variable overrides a preference or key
  setting, the shell environment wins for this run. To use the saved value,
  unset that variable in your shell.
