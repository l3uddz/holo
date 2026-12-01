# Configuration

## Host preferences: `holo config`

Preferences are stored in `~/.config/holo/config.toml` (`$XDG_CONFIG_HOME` is
honoured, and `$HOLO_CONFIG` overrides the path).

```sh
holo config                       # list keys, variables and values
holo config set lan_ip 192.0.2.10
holo config get data_dir
holo config unset lan_ip
holo config path
```

| Key | Variable | Default | Meaning |
| --- | --- | --- | --- |
| `data_dir` | `HOLO_DATA_DIR` | `/opt` | Host directory for persistent app data |
| `stacks_dir` | `HOLO_STACKS_DIR` | `$HOME/holo` | Directory in which `holo stack new` creates stacks |
| `backup_dir` | `HOLO_BACKUP_DIR` | `$HOME/holo-backups` | Directory that holds backup runs |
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
| `autoheal_label` | `HOLO_AUTOHEAL_LABEL` | | Label that holo adds to each service for [autoheal](#autoheal-holo-docker-new---template-autoheal) |

Values are validated when set. Every command that holo runs (`docker` and
plugins) receives them as the variables above. A non-empty variable that is
already set in the environment overrides the file everywhere, including holo's
own use of `data_dir`, so `HOLO_PUBLIC_DOMAIN=test.example holo docker config`
works for one-off runs. `holo config` shows such values as `(from HOLO_...)`.

Commands that change `config.toml`, `env.toml` or the stack registry run one
at a time. They take a lock on the file `.config.toml.lock` next to the config
file, and a command that has to wait for another one says so.

**`docker_gid` is detected.** While it is unset, `holo docker up`, `config` and `down` run `docker context inspect` to find the socket that `docker` uses. If that is the root-owned `/var/run/docker.sock` with group read and write, holo passes the socket's GID to `docker` as `HOLO_DOCKER_GID`. This is the usual rootful setup. A container such as the Dockflare socket proxy can then open the socket through that group without running as root. With rootless Docker, user-namespace remapping, Docker Desktop, a remote daemon, or another socket path, holo detects nothing. In those setups, set `docker_gid` to the GID that the container sees on the mounted socket. holo does not support them automatically. Only holo's own `docker` commands get the detected value; plugins see `HOLO_DOCKER_GID` only when `docker_gid` is set.

## Key settings: `holo env`

Some services need settings that only you have, such as a tunnel token. Store
them with `holo env` instead of editing files:

```sh
holo env set TUNNEL_TOKEN            # asks for the value without echoing it
printf '%s' "$TOKEN" | holo env set TUNNEL_TOKEN   # or reads it from stdin
holo env                             # list names with masked values
holo env get TUNNEL_TOKEN            # print one value in full
holo env unset TUNNEL_TOKEN
holo env path
```

- **Where values live:** in `env.toml` next to the config file, with mode
  0600. holo warns when other users can read the file. Keep values out of
  `holo env set NAME VALUE` for secrets, since the shell history keeps them.
- **Names:** host-wide, one value for every stack. A name uses uppercase
  letters, digits and `_`. Names that would change holo, Docker or how
  programs start are refused: the prefixes `HOLO_` (use `holo config`),
  `COMPOSE_`, `DOCKER_`, `BUILDKIT_`, `LC_` and `LD_`, and `PATH`, `HOME`,
  `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG`, `TERM`, `BASH_ENV` and
  `ENV`.
- **Masking:** outside `holo env get`, a value shows as its first and last
  character with eight `*` between, such as `a********z`, or as `********`
  when it has eight characters or fewer.
- **Use in a stack:** every `docker` command and plugin that holo runs
  receives the stored variables, so a Compose file reads
  `${TUNNEL_TOKEN:?run holo env set TUNNEL_TOKEN}`. A non-empty variable in
  holo's own environment wins, so `TUNNEL_TOKEN=other holo docker config` works
  for one run.
- **The stack's `.env`:** stays for extra or advanced settings. A stored
  variable wins over the same name in `.env`, because Compose prefers the
  variables it receives. A stack can keep its own `.env` value for a name that
  neither `holo env` nor the environment sets.
- **Output holo does not control:** holo masks values in its own output only.
  `docker` commands such as `up` print their own output, and plugins receive
  the full values.
