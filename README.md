# holo

An extensible server management CLI, written in Rust.

```sh
holo config set public_domain example.com   # host preferences
holo docker up                              # deploy a Compose stack
holo docker down
holo <name> ...                             # runs the holo-<name> plugin from PATH
```

## Install

```sh
cargo install --git https://github.com/l3uddz/holo --locked holo
```

From a checkout: `mise run install` (or `cargo install --path crates/holo --locked`).

## Logging

Logs go to stderr at `info` by default, with a line for each step. `-v` adds
debug output (every command holo runs), `-vv` adds trace output (exported
variables), and `-q` shows warnings and errors only. Command output such as
`holo docker ls` goes to stdout.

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
| `public_domain` | `HOLO_PUBLIC_DOMAIN` | | Public DNS domain for service hostnames |
| `public_ip` | `HOLO_PUBLIC_IP` | | Public IP address of this host |
| `lan_ip` | `HOLO_LAN_IP` | | LAN or private-network IP address |
| `hostname` | `HOLO_HOSTNAME` | | Short name of this host |
| `timezone` | `HOLO_TIMEZONE` | | IANA time zone, such as `Europe/London` |
| `user` | `HOLO_USER` | | User that owns app data |
| `uid` | `HOLO_UID` | | UID that containers run as |
| `gid` | `HOLO_GID` | | GID that containers run as |

Values are validated when set. Every command that holo runs (`docker` and
plugins) receives them as the variables above. A non-empty variable that is
already set in the environment overrides the file everywhere, including holo's
own use of `data_dir`, so `HOLO_PUBLIC_DOMAIN=test.example holo docker config`
works for one-off runs. `holo config` shows such values as `(from HOLO_...)`.

## Docker stacks: `holo docker`

A stack is a directory with a base `compose.yml` and service directories under
`core/` and `app/`:

```text
stack/
├── compose.yml              # base: networks, shared settings
├── .env                     # stack variables (optional)
├── core/<service>/compose.yml
└── app/<service>/compose.yml
```

| Command | What it does |
| --- | --- |
| `holo docker up` | Generate includes, create bind-mount paths, log in to GHCR, pull, `up -d --remove-orphans`, prune unused images |
| `holo docker down` | Generate includes and `down --remove-orphans` |
| `holo docker config` | Generate includes and validate with `docker compose config --quiet` |
| `holo docker ls` | List services and whether they are enabled |
| `holo docker enable <service>` | Remove the service's `.disabled` marker |
| `holo docker disable <service>` | Create the service's `.disabled` marker |

holo finds the stack by searching upwards from the current directory for a
`compose.yml` beside `core/` or `app/`, falling back to the current directory
if it has a `compose.yml`. Use `--dir <path>` to point at one.

- **Includes.** `compose.auto.yml` (generated, keep it gitignored) lists every
  enabled service: `core` first, then `app`, each sorted by path in byte
  order (as `stack.sh` did under the C locale; include order does not change
  Compose's result). A regular `.disabled` file in a service directory excludes it. Hidden
  directories are skipped.
- **Bind mounts.** Before `up`, missing bind-mount sources inside `data_dir`
  are created. A missing path whose last component contains a dot is treated
  as a file mount, so only its parent directory is created.
- **GHCR login.** When `GHCR_TOKEN` is set in the stack's `.env` (or the
  environment), holo runs `docker login ghcr.io` as `GHCR_USER` (default: the
  current user), passing the token on stdin.
- **Secrets.** holo never prints `docker compose config` output, discards its
  diagnostics during bind-mount inspection, and never shows unparsable `.env`
  lines. `holo docker config` passes Compose's own error messages through so
  you can fix them; like `docker compose` itself, those can quote values.
- **Variables.** Compose files and `.env` files can use the `HOLO_*`
  preferences, for example `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}` in `.env` or
  `${HOLO_DATA_DIR}/redis:/data` in a volume.

### Migrating from `stack.sh`

holo replaces the `stack.sh` deploy script that these stacks used. The
generated `compose.auto.yml` is byte-for-byte the same, the Compose project
name is unchanged (it still comes from the stack directory), and existing
`.env` variables keep working because holo only adds `HOLO_*` variables. With
the default `data_dir` of `/opt`, bind mounts under `/opt` are created as
before. Run `holo docker config` to compare, then `holo docker up` in place of
`./stack.sh`.

## Plugins

`holo <name> [args...]` runs `holo-<name> [args...]` from `PATH` when `<name>`
is not a built-in command, like `git` and `cargo` subcommands. Plugins can be
written in any language. They inherit the environment plus:

- the `HOLO_*` preferences listed above, and
- `HOLO_LOG`: holo's log level (`off`, `error`, `warn`, `info`, `debug` or `trace`).

holo exits with the plugin's exit code. Plugin names may contain only ASCII
letters, digits, `-` and `_`.

## Roadmap

- `holo update`: self-update to the latest release (needs a release pipeline
  that publishes checksummed binaries).
- `holo server up`: host maintenance such as package updates.
- `holo backup`: btrfs snapshot of `data_dir`, archive to tar, upload to
  Google Drive and remove the snapshot, with no container downtime.
- `holo restore`: restore from such a backup.

## Development

Tasks are defined in [mise.toml](mise.toml) and CI runs the same ones:

```sh
mise run check   # fmt, clippy, docs, typos, actionlint
mise run test
mise run deny    # advisories, licenses, bans, sources
mise run msrv    # build on the minimum supported Rust version
mise run ci      # all of the above
```

See [AGENTS.md](AGENTS.md) for the architecture and contribution rules.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
