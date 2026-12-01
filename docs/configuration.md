# Configuration

This page helps you set the preferences of a host with `holo config`, and
store key settings such as tokens with `holo env`.

A preference is a host setting, such as the folder for app data. A key
setting is a variable that only you have, such as a tunnel token. holo gives
both to every `docker` command and plugin that it runs.

## Set preferences: `holo config`

```sh
holo config                       # list keys, variables and values
holo config set lan_ip 192.0.2.10
holo config get data_dir
holo config unset lan_ip
holo config path
```

holo stores preferences in `~/.config/holo/config.toml`. If
`$XDG_CONFIG_HOME` is set, holo uses it instead of `~/.config`. If
`$HOLO_CONFIG` is set, holo uses that path for the file.

holo makes sure that a value is valid when you set it. `holo config unset`
removes a key, so the key gets its default again.

## Preferences

| Key | Variable | Default | Meaning |
| --- | --- | --- | --- |
| `data_dir` | `HOLO_DATA_DIR` | `/opt` | Host folder for persistent app data |
| `stacks_dir` | `HOLO_STACKS_DIR` | `$HOME/holo` | Folder in which `holo stack new` creates stacks |
| `backup_dir` | `HOLO_BACKUP_DIR` | `$HOME/holo-backups` | Folder that holds backup runs |
| `docker_network` | `HOLO_DOCKER_NETWORK` | `holo` | Docker network that stack containers join |
| `public_domain` | `HOLO_PUBLIC_DOMAIN` | | Public DNS domain for service hostnames |
| `public_ip` | `HOLO_PUBLIC_IP` | | Public IP address of this host |
| `lan_ip` | `HOLO_LAN_IP` | | LAN or private-network IP address |
| `hostname` | `HOLO_HOSTNAME` | | Short name of this host |
| `timezone` | `HOLO_TIMEZONE` | | IANA time zone, such as `Europe/London` |
| `user` | `HOLO_USER` | | User that owns app data |
| `uid` | `HOLO_UID` | | UID that containers run as |
| `gid` | `HOLO_GID` | | GID that containers run as |
| `docker_gid` | `HOLO_DOCKER_GID` | detected | GID of the Docker socket, for containers that use it |
| `tunnel_network` | `HOLO_TUNNEL_NETWORK` | `holo_tunnel` | Docker network that tunnel services and cloudflared share |
| `direct_network` | `HOLO_DIRECT_NETWORK` | `holo_direct` | Docker network that direct services and Caddy share |
| `dockflare_public_group` | `HOLO_DOCKFLARE_PUBLIC_GROUP` | `public-default-bypass` | Dockflare Access group for public tunnel routes |
| `dockflare_private_group` | `HOLO_DOCKFLARE_PRIVATE_GROUP` | `authenticated-default` | Dockflare Access group for private tunnel routes |
| `autoheal_label` | `HOLO_AUTOHEAL_LABEL` | | Label that holo adds to each service for [autoheal](autoheal.md) |

## Use a preference in a stack

Every command that holo runs, `docker` and plugins, gets the preferences as
the variables in the table. So a Compose file or a stack's `.env` file can
use them. For example, write `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}` in `.env`,
or `${HOLO_DATA_DIR}/redis:/data` in a volume.

## Change a preference for one run

A variable in the environment wins over the file, if it is not empty. This
is also true for the use of `data_dir` by holo itself. So this command uses
another domain for one run:

```sh
HOLO_PUBLIC_DOMAIN=test.example holo docker config
```

`holo config` shows such a value as `(from HOLO_...)`.

## Store key settings: `holo env`

Some services need values that only you have, such as a tunnel token. Store
them with `holo env`, and do not edit files:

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
mode 0600. holo warns when other users can read the file.

### Names

A name is for the whole host: one value for every stack. A name uses
uppercase letters, digits and `_`. holo refuses names that would change
holo, Docker or how programs start:

- names that start with `HOLO_` (use `holo config` for these), `COMPOSE_`,
  `DOCKER_`, `BUILDKIT_`, `LC_` or `LD_`;
- `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG`,
  `TERM`, `BASH_ENV` and `ENV`.

### Masked values

Outside `holo env get`, holo shows a value masked. It shows the first and the
last character with eight `*` between them, such as `a********z`. A value of
eight characters or fewer shows as `********`.

holo masks values in its own output only. `docker` commands such as `up`
print their own output, and plugins get the full values.

### Use a key setting in a stack

Every `docker` command and plugin that holo runs gets the stored variables.
So a Compose file can read a value, and stop with a hint when it is
missing: `${TUNNEL_TOKEN:?run holo env set TUNNEL_TOKEN}`.

A variable in the environment of holo wins, if it is not empty. So
`TUNNEL_TOKEN=other holo docker config` uses another value for one run.

### The stack's `.env` file

A stack can keep its `.env` file for extra or advanced settings. A stored
variable wins over the same name in `.env`, because Compose prefers the
variables that it gets from its environment. A stack keeps its own `.env`
value for a name that neither `holo env` nor the environment sets.

## Changes run one at a time

Commands that change `config.toml`, `env.toml` or the list of registered
stacks run one at a time. They take a lock on the file `.config.toml.lock`
next to the configuration file. A command that must wait for another one
says so.

## The GID of the Docker socket

While `docker_gid` is unset, holo detects it. `holo docker up`, `config` and
`down` run `docker context inspect` to find the socket that `docker` uses.
If that socket is the root-owned `/var/run/docker.sock` with group read and
write, holo gives its GID to `docker` as `HOLO_DOCKER_GID`. This is the
usual rootful setup. A container such as the Dockflare socket proxy can then
open the socket through that group, and it does not need to run as root.

holo detects nothing in these setups: rootless Docker, user-namespace
remapping, Docker Desktop, a remote daemon, or another socket path. holo
does not support them automatically. In these setups, set `docker_gid` to
the GID that the container sees on the mounted socket.

Only the `docker` commands of holo get the detected value. Plugins see
`HOLO_DOCKER_GID` only when `docker_gid` is set.

## If something goes wrong

- If Compose stops with `run holo config set docker_gid <gid>`, holo could
  not detect the GID of the socket. Set `docker_gid` as described in
  [The GID of the Docker socket](#the-gid-of-the-docker-socket).
- If Compose stops with a hint such as `run holo config set uid <uid>`, set
  that preference.
- If `holo env set` refuses a name, the name is reserved. See
  [Names](#names).
- If holo warns that other users can read `env.toml`, run the
  `chmod 600` command that the warning names.
- If holo warns that a key or a name is set in the environment and
  overrides the file or the stored value, the environment wins for this
  run. Unset the variable in your shell to use the stored value.
