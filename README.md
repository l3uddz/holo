# holo

An extensible server management CLI, written in Rust.

```sh
holo config set public_domain example.com   # host preferences
holo env set TUNNEL_TOKEN                   # a key setting, asked for without echo
holo stack new media                        # create ~/holo/media and register it
holo docker new whoami --image traefik/whoami:v1.10 --public 80   # add a service
holo docker up media                        # deploy one stack
holo docker up                              # deploy every registered stack
holo tui                                    # view stacks in a terminal
holo backup create                          # save the configuration, stacks and app data
holo backup verify latest                   # check the newest finished run
holo update                                 # update holo, its plugins and templates
holo plugin add health example/holo-health  # install a plugin from its releases
holo <name> ...                             # runs the holo-<name> plugin
```

## Install

Each release publishes a static x86_64 Linux binary, `holo-x86_64-unknown-linux-musl.tar.gz`, and its checksum in `SHA256SUMS`. With the [GitHub CLI](https://cli.github.com/) signed in, which also works while the repository is private:

```sh
gh release download --repo l3uddz/holo \
  --pattern holo-x86_64-unknown-linux-musl.tar.gz --pattern SHA256SUMS
sha256sum -c SHA256SUMS
tar -xzf holo-x86_64-unknown-linux-musl.tar.gz holo
install -m 0755 holo ~/.local/bin/holo
holo --version
```

Without a tag, `gh release download` fetches the latest release. Put a tag such as `v0.1.0` after `download` to install that version.

Install holo into a directory that your user can write to, such as `~/.local/bin`, so that `holo update` can replace it later.

From source: `cargo install --git https://github.com/l3uddz/holo --locked holo`, or `mise run install` from a checkout.

## Updating: `holo update`

```sh
holo update           # install the latest release of holo and of each plugin,
                      # then update the managed template files
holo update --check   # only show what is installed and what would change
holo update --force   # also rewrite template files that were edited by hand
```

`holo update` checks holo first, then each plugin installed with `holo plugin add`, in name order, then the [managed template files](#managed-template-files). For each newer release, it does three things:

1. It downloads the archive and `SHA256SUMS`, and checks the checksum.
2. It takes only the binary out of the archive.
3. It renames the new binary over the old one, so a binary is never half written.

A release is newer when its tag, `vMAJOR.MINOR.PATCH`, is greater than the installed version. holo skips any other tag with a warning, and it never downgrades. When one plugin fails, holo logs an error for it, continues with the others, and exits with 1.

**The new binary finishes the update.** After holo replaces itself, it runs the new binary in its place, with the same arguments, so the plugins and templates are updated by the new holo and its newer templates. The new holo sends no second request for its own release. It stops with an error if its version is not the one that was installed. If the new binary can't start, holo says so: run `holo update` again. `--check` installs nothing, so it never hands off.

Backups, restores and updates share a lock. If the lock is held, an update
exits before it installs anything. `holo update --check` can still run.

**Templates.** For each registered stack, `holo update` looks at every service whose `compose.yml` is a managed template file. When the file is at an older template version, holo rewrites it with the current template, for the service name in its header. Then it says to run `holo docker up <stack>`. holo never deploys by itself, and never changes `compose.local.yml`, `.disabled` or a file without a header.

- **A file edited by hand** at an older version is left alone, with an error. Copy the changes you want to keep to `compose.local.yml` next to it, then run `holo update --force`. `--force` replaces every edited template file, so save the changes of each first. A file at the current version is never rewritten, edited or not.
- **The rewrite** writes the new file in the service directory that holo checked, and keeps the old file's owner, group, mode and access ACL. If the file changes while holo replaces it, holo puts the changed version back and fails. Where the filesystem can't swap two files in one step, as on some network filesystems, a program that saves the file at that moment can still lose its save.
- **A broken file** is an error, even with `--force`: a malformed header, a managed file behind a link, or a `compose.yml` that is not a regular file.
- **A stack holo can't scan**, such as one with a service directory that holo may not enter, is an error for that stack. A registered stack whose directory is missing gives a warning only.
- holo continues with the other services and stacks, and exits with 1 when any of these errors happened.

**`--check`** prints one line for holo, one for each plugin, and one for each managed template file, and changes nothing. A template file's line is `<stack>/<name>`, the template and its version, and then `-> <version>`, `up to date`, `edited` or `unknown template`. A file that failed its check shows `failed`, and so does a stack that holo couldn't scan, as `<stack>  failed`. `--check` exits with 1 only for a `failed` line, and doesn't take `--force`. It compares the files with the templates of the holo that runs it, so after an update of holo, `holo update` may still rewrite files that `--check` showed as `up to date`.

```text
holo             0.1.0        up to date
infra/dockflare  dockflare 0  -> 1
```

**Token.** holo talks to the GitHub API itself, over HTTPS with the system's CA certificates. It sends a GitHub token when it finds one, in this order:

1. `GITHUB_TOKEN` in its environment;
2. `GH_TOKEN` in its environment;
3. `GITHUB_TOKEN` stored with `holo env set GITHUB_TOKEN`.

A private repository needs a token. A public one works without, but a token is still recommended: GitHub allows 60 API requests an hour from one IP address without a token, and 5,000 with one. When the limit is reached, holo stops and says when to try again.

The best token is a fine-grained one that can only read the contents of the repositories that holo installs from. Pass it for one run, as in `GITHUB_TOKEN=<token> holo update`, typed or read from a file only you can read. On a host where the GitHub CLI is signed in, this also works, but the CLI's token has every scope the CLI was granted:

```sh
GITHUB_TOKEN="$(gh auth token)" holo update
```

A token stored with `holo env`, or exported for your whole shell, also reaches `docker compose` and plugins, as every stored variable does. holo's own requests send the token only to `https://api.github.com`. When GitHub redirects a download to its asset storage, holo drops the token. holo never logs the token or a download URL.

## Logging

Logs go to stderr at `info` by default, with a line for each step. `-v` adds
debug output (every command holo runs), `-vv` adds trace output (exported
variables), and `-q` shows warnings and errors only. Command output such as
`holo docker ls` goes to stdout. Trace output masks the value of every
variable that is not a `HOLO_*` preference.

At the default level and with `-q`, each line starts with an icon: `→` a step
that starts, `✓` a step that finished, `·` a note, `!` a warning and `✗` an
error. The output of `docker` appears live under the step that ran it,
indented by four spaces, as plain lines:

```text
→ ensuring bind-mount paths under /opt exist
    created /opt/redis
✓ bind-mount paths ready: 1 created, 0 existed
→ pulling images
     Image redis:alpine Pulled
→ starting containers
     Container stack-redis-1 Started
→ removing images the stack replaced
    removed image 73aaf090f3d8
✓ removed 1 replaced image(s)
✓ stack is up
```

The icons are coloured only when stderr is a terminal and `NO_COLOR` is not
set. `-v` and `-vv` show timestamps, targets and level names instead of icons.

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

## Docker stacks: `holo docker`

A stack is a directory with one directory per service:

```text
media/
├── .holo-stack              # marks the stack, also while it has no service
├── compose.yml              # optional: extra shared settings
├── .env                     # optional: stack variables
├── plex/compose.yml
└── plex/compose.local.yml   # optional: changes for this host
```

A directory counts as a service only when it holds a `compose.yml`. holo
skips hidden directories and `lost+found`. The empty file `.holo-stack` tells
an empty stack apart from an empty mount point; `holo stack new`,
`holo stack add` and `holo docker up` write it, and nothing removes it.

| Command | What it does |
| --- | --- |
| `holo docker up [<stack>…]` | Generate the Compose file, create the network and bind-mount paths, log in to GHCR, pull, `up -d --remove-orphans`, remove the images the stack replaced (see below) |
| `holo docker down [<stack>…]` | Generate the Compose file and `down --remove-orphans` (the network is kept) |
| `holo docker config [<stack>…]` | Generate the Compose file and validate with `docker compose config --quiet` |
| `holo docker ls [<stack>…]` | List services and whether they are enabled |
| `holo docker enable <service>` | Remove the service's `.disabled` marker |
| `holo docker disable <service>` | Create the service's `.disabled` marker |
| `holo docker new [<stack>/]<name> --image <image> [--public <port> \| --private <port> \| --direct <port>]` | Create a service from holo's template |
| `holo docker new [<stack>/]<name> --template <template>` | Create a service from a built-in template |
| `holo docker override <service> [--label K=V] [--env K=V] [--unset-label K] [--unset-env K] [--compose-service <name>]` | Change the service's `compose.local.yml`, or open it in your editor, then validate |
| `holo docker access <service> --email <address> [--login <name> \| --group <id>] [--check] [--yes]` | Put a Dockflare service's UI route behind Cloudflare Access, then prove it (see [below](#reaching-the-ui-through-the-tunnel)) |

holo works only on registered stacks ([Several stacks](#several-stacks)),
never on the current folder, so every command works the same from any folder.
`up`, `down`, `config` and `ls` act on the stacks you name, in that order, or
on every registered stack when you name none, with the
[infra stack](#the-infra-stack) first (last for `down`). A `<service>` is its
name, such as `plex`, or, when two stacks have that name, `media/plex`. holo
finds it in whichever registered stack has it.

- **Generated files.** holo writes `compose.auto.yml` and
  `compose.auto.labels.yml`, and `compose.auto.ingress.yml` when a service
  gets a tunnel route (see below); keep `compose.auto*.yml` out of version
  control.
  `compose.auto.yml` sets the stack's default network to `docker_network` and
  includes every enabled service, sorted by path in byte order. A regular `.disabled` file in a service directory
  excludes it, and hidden directories are skipped.
- **Local overrides.** A regular `compose.local.yml` in a service directory
  changes that service on this host without editing its `compose.yml`, for
  example one that came from a template or a shared stack repository. holo
  includes it after `compose.yml` as one entry
  (`- path: [./web/compose.yml, ./web/compose.local.yml]`), so
  Compose merges the two with its usual rules for multiple files, where
  `!reset` removes a setting (`labels: !reset {}`) and `!override` replaces
  one. Relative paths in it resolve from the service
  directory. holo does not load `compose.override.yml` for services. If
  several hosts deploy the stack from one repository, add
  `compose.local.yml` to its `.gitignore`. `holo -v docker config` shows
  each include that has an override.
- **Network.** The stack's default network is the external network
  `docker_network` (default `holo`), so every service that does not declare
  its own `networks` joins it. `holo docker up` creates it if it is missing;
  `down` leaves it in place so other stacks and containers can share it.
- **Labels.** Every service gets `holo.managed=true` and
  `holo.stack=<stack directory name>`, merged with its own labels, and the
  network holo creates gets `holo.managed=true`. Find them with, for example,
  `docker ps --filter label=holo.stack=mystack`. The labels cover every
  service Compose resolves, including those behind any profile; if they
  cannot be listed, holo warns and continues without labels. Stack directory
  names must be UTF-8. While `autoheal_label` is set, services also get
  that label, set to `true` (see [Autoheal](#autoheal-holo-docker-new---template-autoheal)).
- **Base file.** A `compose.yml` in the stack root is optional. When present it
  is loaded first (`-f compose.yml -f compose.auto.yml`), so it can add shared
  settings while the generated network still applies. It must not configure
  `networks.default` beyond its name; holo reports such settings as an error.
- **Bind mounts.** Before `up`, missing bind-mount sources inside `data_dir`
  are created. A missing path whose last component contains a dot is treated
  as a file mount, so only its parent directory is created. New directories
  get mode `0750`, so other users can't read a service's data. A stricter
  umask narrows it. A default ACL on `data_dir` still applies, but grants no
  more than read and enter. holo never
  changes a directory that exists; tighten an older one with
  `chmod 750 <data_dir>/<name>`.
- **Replaced images.** After `up -d`, holo removes the images that the
  stack's containers used before it and that none of its containers use
  now, one at a time with `docker image rm --no-prune`. Docker refuses an
  image that any container still uses. holo removes an image only when it
  has no tag, or when its one tag is the plain tag the stack used. A
  service of the stack that still names an image, by its ID or by the
  reference the stack used, keeps it, also with no containers. Another tag keeps an image, so
  `docker tag` an image you want to keep. holo removes nothing while a
  container on the host has an `image` mount, or when a listing or lookup
  fails (the listing of the host's containers gets one retry), and this
  step never fails `up`. Docker cannot show some needs: a
  stack that is down and has no containers, or a service in an inactive
  profile or a Dockerfile that names a local image. holo guards only
  against what this host's own stacks do. Before this release, `up` ran
  `docker image prune -a -f` for the whole host. To remove the images it
  leaves now, run `docker image prune -a` by hand when nothing needs them.
- **GHCR login.** When `GHCR_TOKEN` is set, holo runs `docker login ghcr.io`
  as `GHCR_USER` (default: the current user), passing the token on stdin and
  showing the user masked. Each of the two names takes the first non-empty
  value from holo's environment, then `holo env`, then the stack's `.env`, so
  `holo env set GHCR_TOKEN` is enough. An empty variable in the environment
  falls through to the next source here, while a Compose file that reads
  `${GHCR_TOKEN}` sees it as empty.
- **Variables in two places.** `up` and `config` warn about each name that
  `holo env` stores and the stack's `.env` also sets, and say which value
  `docker compose` uses. `config` reads `.env` only when variables are stored,
  and `down` never reads it.
- **Secrets.** holo never prints `docker compose config` output, discards its
  diagnostics during bind-mount inspection, and never shows unparsable `.env`
  lines. `holo docker config` passes Compose's own error messages through so
  you can fix them; like `docker compose` itself, those can quote values.
- **Variables.** Compose files and `.env` files can use the `HOLO_*`
  preferences and the variables stored with `holo env`, for example `PUBLIC_DOMAIN=${HOLO_PUBLIC_DOMAIN}` in `.env` or
  `${HOLO_DATA_DIR}/redis:/data` in a volume.

### Changing a service on one host: `holo docker override`

`holo docker override <service>` changes the service's `compose.local.yml`
(see local overrides above). The service is given as for `enable`.

**With flags**, holo sets or removes labels and environment variables
without an editor:

```sh
holo docker override web --label holo.ingress=private
holo docker override web --env TZ=UTC --unset-label holo.port
```

- `--label KEY=VALUE` and `--env KEY=VALUE` set an entry, and
  `--unset-label KEY` and `--unset-env KEY` remove one. Each flag may repeat.
  holo creates the file when it is missing.
- holo changes only the lines of those entries, and keeps every other line,
  comments included. Entries go under the Compose service whose name is the
  service directory's name. To change another one in the same directory,
  such as `<name>-redis` of the Dockflare template, add
  `--compose-service <name>`. A name the stack doesn't define fails the
  check, and holo puts the file back.
- **An unset removes only holo's entry.** A label or variable that the
  service's `compose.yml` sets stays. To change it, set it to another value,
  or reset it in the editor with `!reset`.
- When an unset removes a service's last entry, holo also removes the
  service from the file, and deletes the file when nothing else is left in
  it. A comment keeps it.
- A value is written exactly as given, in double quotes, so Compose still
  reads `${NAME}` in it. Write `$$` for a literal `$`.
- **Secrets** don't belong in `compose.local.yml`, which is plain text. Store
  them with `holo env set NAME`, and write `--env NAME='${NAME}'`.
- holo never logs a value, only the keys.
- A plain value such as `A: 001` is rewritten as the string `"001"`, even
  when its text is the same, because Compose may read the plain value as
  another type.
- holo refuses a file it can't edit line by line, and changes nothing. That
  includes:
  - a link to the file or its directory;
  - labels written as a list (`- a=1`) or a flow map (`{a: 1}`);
  - `!reset`, and inherited entries (`<<: *defaults`);
  - a `|+` or `>+` block scalar anywhere in the file.

  The error names the line, and says to use the editor.
- Then holo validates the stack, as `holo docker config` does. **If that
  fails, holo puts the file back as it was** and checks the stack again, so
  the generated `compose.auto*.yml` files match it. The error says whether
  the stack also fails without the change. Validation covers the whole
  stack, so a stack that is already invalid refuses every edit. Run
  `holo docker config` to see why.

**Without flags**, holo opens the file in your editor: the one `VISUAL`
names, else `EDITOR`, else `vi`.

- If the file is missing, holo first creates it with a commented starting
  point. When you save nothing, holo removes it again.
- holo runs the variable as shell text, so it may hold options. A graphical
  editor must wait until you close the file, for example `code --wait`.
- After the editor exits, holo validates the stack. It keeps your edit even
  when validation fails, and says to run the command again to fix it.

Then run `holo docker up <stack>` to apply the change.

### Adding a service: `holo docker new`

`holo docker new whoami --image traefik/whoami:v1.10` creates
`whoami/compose.yml` from holo's opinionated template: the container runs
as `uid`/`gid` from `holo config`, uses `timezone`, keeps its data in
`${HOLO_DATA_DIR}/whoami`, and restarts unless stopped. Its hostname is
`whoami.internal`, the name other containers on the stack's network use to
reach it. Compose stops with a hint such as `run holo config set uid <uid>`
until those preferences are set. The file is yours to edit afterwards; holo
still adds its labels and network when it deploys. For changes on one host
only, use a `compose.local.yml` next to it (see local overrides above).

Names must be lowercase DNS labels (letters, digits and `-`, at most 63
characters, starting and ending with a letter or digit), so `<name>.internal`
is a valid hostname. `core` and `app` are not allowed, because older holo
versions used folders of these names. An existing service is never
overwritten.

When more than one stack other than `infra` is registered, name the stack
first: `holo docker new media/whoami …`. Without a name, holo never picks
`infra`.

Add `--public <port>` or `--private <port>` to give the new service a
tunnel route on that container port, or `--direct <port>` for a
[direct route](#direct-routes-holo-docker-new---template-caddy):
`holo docker new whoami --image traefik/whoami:v1.10 --public 80`
writes the `holo.ingress` and `holo.port` labels described below.

Instead of `--image`, `--template <template>` creates the service from a
built-in template: `dockflare` ([below](#dockflare-holo-docker-new---template-dockflare)),
`caddy` ([below](#direct-routes-holo-docker-new---template-caddy)) or
`autoheal` ([below](#autoheal-holo-docker-new---template-autoheal)).
These three are infra templates: each makes a host-wide service, which
goes to the [infra stack](#the-infra-stack). A template takes no `--public`,
`--private` or `--direct`, and the same name rules apply.

#### Managed template files

A `compose.yml` made with `--template` is managed by holo. Its first line
records the template, the template's version, the service name, and the
SHA-256 checksum of the rest of the file:

```text
# holo-template: template=dockflare version=1 service=dockflare sha256=<64 hex digits>
```

When a newer holo has a newer version of the template, `holo update` rewrites
the file ([Updating](#updating-holo-update)). Leave the file and its first
line as they are, and put your changes in `compose.local.yml` next to it,
which holo never changes. A file whose first line is removed is no longer
managed, and `holo update` leaves it alone.

**Template networks.** The private networks of the `dockflare`, `caddy` and
`autoheal` templates are named `holo_<name>_internal`, and for Dockflare
also `holo_<name>_egress`, whatever the stack is called. Before Dockflare 6,
Caddy 4 and autoheal 3, Compose named them after the stack, such as
`base_dockflare_internal`. After `holo update` to these versions, run
`holo docker down <stack>` and then `holo docker up <stack>`;
the routes are down in between. A plain `up` is not enough: Compose keeps the
existing containers, removes their old networks and then cannot start them.
`down` removes the old networks too.

**Adopting a service made before managed files.** A service created with
`--template` by an older holo has no header. These steps replace only its
`compose.yml`:

1. Move your changes from `compose.yml` to `compose.local.yml`, and keep a
   copy of `compose.yml`.
2. Generate the managed file in a scratch stack, with its own config, so that
   no registered stack's names get in the way:

   ```sh
   mkdir -p /tmp/adopt && touch /tmp/adopt/.holo-stack
   export HOLO_CONFIG=/tmp/adopt/config.toml
   holo config set public_domain example.com   # any domain: the file reads it at deploy time
   holo stack add /tmp/adopt --name infra
   holo docker new <name> --template dockflare
   unset HOLO_CONFIG
   ```

3. Copy `/tmp/adopt/<name>/compose.yml` over the service's
   `compose.yml`, then delete `/tmp/adopt`.

`.disabled`, `compose.local.yml`, the service's other files, and its data in
`data_dir` stay as they are. Run `holo docker up <stack>` to deploy
the new file.

### Tunnel ingress

A service can be reachable through a Cloudflare tunnel run by
[Dockflare](https://github.com/ChrispyBacon-dev/DockFlare). Ingress is
optional: a stack can route any, all or none of its services, and a host
without a tunnel simply deploys them without routes. A service asks for a
route with two labels in its own Compose file:

```yaml
services:
  whoami:
    labels:
      holo.ingress: public   # public, private, direct or none
      holo.port: "80"        # the container port
```

`direct` is a route through Caddy instead of the tunnel; see
[Direct routes](#direct-routes-holo-docker-new---template-caddy). For
`public` and `private`, on `holo docker up` and `holo docker config`, holo
reads the resolved configuration and writes `compose.auto.ingress.yml` for
each such service:

- `dockflare.hostname` is `<service>.<public_domain>`, such as
  `whoami.example.com`;
- `dockflare.service` is `http://<hostname>:<port>`, using the service's own
  `hostname` (such as `whoami.internal`) or else its service name;
- `dockflare.access.groups` is `dockflare_public_group` for `public` and
  `dockflare_private_group` for `private`. The defaults are Dockflare's
  built-in `public-default-bypass` and `authenticated-default` groups. Any
  group must exist in Dockflare, or the route has no Access
  ([below](#access-groups));
- the service joins `tunnel_network` (default `holo_tunnel`), which `up`
  creates if it is missing, and keeps its default network. If
  `tunnel_network` is the same as `docker_network`, holo uses the stack's
  default network instead;
- `holo.ingress.hostname` records the route on the container, so
  `docker ps --filter label=holo.ingress.hostname` lists routed containers.

A service on `network_mode: host` is routed to `http://<lan_ip>:<port>` and
gets no network. A service that sets its own `dockflare.*` labels, for
example for path rules, keeps them: holo only adds the tunnel network.

holo never fails a command over a route. It logs and skips the route when
`public_domain` is unset, when `holo.ingress` or `holo.port` is invalid, when
the service name is not a valid hostname or is used by another registered
stack, when the service uses another `network_mode`, and when a host-mode
service has no `lan_ip`. To turn a route off on one host, set
`holo.ingress: none` in that service's `compose.local.yml`.

#### Tunnel controllers

The container that serves the routes, cloudflared, carries the label
`holo.ingress.controller: tunnel`. holo attaches it to `tunnel_network` the
same way as a routed service, and gives it no route of its own. So `up`
creates the tunnel network even in a stack whose only tunnel user is
cloudflared. The [Dockflare template](#dockflare-holo-docker-new---template-dockflare)
sets this label for you.

After a `holo docker up` that wired at least one route, holo looks for a
running container with that label anywhere on the host, and warns if it finds
none. The warning never fails the command, and the routes stay wired, so the
order in which stacks deploy does not matter. The check only sees whether such
a container runs: it cannot tell that Dockflare is down, that cloudflared has
a wrong token or tunnel ID, or that the tunnel is unhealthy in Cloudflare.

**Adopting a cloudflared you set up by hand.** Until it has the label, every
routed `up` warns. Add the label to its service, for example in its
`compose.local.yml`, and redeploy it:

```yaml
services:
  cloudflared:
    labels:
      holo.ingress.controller: tunnel
```

The label also makes holo attach that container to `tunnel_network`, next to
the networks it already has.

### Direct routes: `holo docker new --template caddy`

Some traffic must not pass through Cloudflare's proxy or tunnel, such as
media streaming. A direct route serves a service on ports 80 and 443 of the
host, through [Caddy](https://caddyserver.com) and
[caddy-docker-proxy](https://github.com/lucaslorentz/caddy-docker-proxy),
with a certificate from Let's Encrypt. Like tunnel routes, direct routes are
optional, per service, and need `public_domain`:

```yaml
services:
  media:
    labels:
      holo.ingress: direct
      holo.port: "32400"
```

For such a service, holo writes these labels into `compose.auto.ingress.yml`:

```yaml
holo.caddy: "media.example.com"
holo.caddy.reverse_proxy: "{{upstreams 32400}}"
holo.ingress.hostname: "media.example.com"
```

and attaches it to `direct_network` (default `holo_direct`), which `up`
creates if it is missing. The same rules apply as for tunnel routes: the
default network is kept, `direct_network` equal to `docker_network` means the
stack's default network, a bad port or name only warns, and
`holo.ingress: none` in `compose.local.yml` turns the route off on one host.

- **Host mode.** A service on `network_mode: host` gets
  `holo.caddy.reverse_proxy: "<lan_ip>:<port>"` and no network. Use an IPv4
  `lan_ip`: `holo_direct` is an IPv4 network, so Caddy cannot reach an IPv6
  one.
- **Your own Caddy labels.** A direct service that sets its own `holo.caddy`
  labels keeps them, and holo only adds the network. That covers
  `holo.caddy`, `holo.caddy.<directive>`, and the numbered forms such as
  `holo.caddy_0` and `holo.caddy_1.<directive>`. Labels that start with
  plain `caddy` are for another Caddy and change nothing. holo warns about
  `caddy_ingress_network` on a direct service: it makes Caddy look for the
  service on another network, so the route may find nothing.

#### The Caddy service

`holo docker new caddy --template caddy` creates two containers:

- **Caddy** (caddy-docker-proxy 2.13.1). It runs as `uid`/`gid` with a
  read-only filesystem and no capabilities, and publishes TCP 80, TCP 443 and
  UDP 443 (HTTP/3). It keeps its certificates, its ACME account and its saved
  configuration in `${HOLO_DATA_DIR}/<name>`, so a backup of `data_dir`
  covers it. Its admin API is off, unless a `holo.caddy` label turns it on.
- **A Docker socket proxy** on a network of its own. It lets only Caddy
  connect, and allows only ping, info, events, the container list and the
  network list.

Before the first `holo docker up`:

1. Allow TCP 80, TCP 443 and UDP 443 to the host, in its firewall and in any
   port forwarding. Docker opens published ports past `ufw` and `firewalld`,
   so they are open as soon as Caddy runs, whatever those say.
2. Create the data folder owned by `uid`/`gid`, also after a restore:
   `install -d -o <uid> -g <gid> <data_dir>/<name>`. holo would otherwise
   create it as the user who runs holo.
3. Let holo create the DNS records: run `holo config set public_ip
   <address>`, and give `CLOUDFLARE_API_TOKEN` the `Zone: DNS: Edit`
   permission (see [DNS records](#dns-records)). Otherwise, create a
   DNS-only (grey cloud, not proxied) record for `<service>.<public_domain>`
   by hand for each direct service, pointing at the host's public address.
   Caddy asks Let's Encrypt for the certificate when it sees the site, and
   gets it once the name points at the host.

`direct_network` must stay a normal bridge network, which holo creates by
default: it is also Caddy's way out to Let's Encrypt.

#### Direct controllers

Caddy carries the label `holo.ingress.controller: direct`, so holo attaches
it to `direct_network` without a route. After a `holo docker up` that wired a
direct route, holo warns if no running container has that label, as it does
for [tunnel controllers](#tunnel-controllers).

#### DNS records

`holo docker up` creates the DNS record of each direct route in Cloudflare,
and `up` and `down` delete the records that holo no longer needs. holo does
this only when all of these hold:

- `public_domain` and `public_ip` are set;
- a Cloudflare API token is available, from `CLOUDFLARE_API_TOKEN` in holo's
  environment or from `holo env set CLOUDFLARE_API_TOKEN`;
- the stack directory name uses only ASCII letters, digits, `.`, `_` and
  `-`, and no other registered stack has that directory name.

Otherwise holo sends no request to Cloudflare. When a stack with direct
routes misses `public_ip` or the token, `up` logs one line that says what is
missing. Other commands, such as `holo docker config`, `disable` and
`access`, never change DNS records.

For DNS records, the token needs `Zone: Zone: Read` and `Zone: DNS: Edit`
(see the token under
[Reaching the UI through the tunnel](#reaching-the-ui-through-the-tunnel)).
holo learns that a permission is missing only from Cloudflare's answer, and
then warns.

**What holo creates.** For each direct route, a DNS-only record with an
automatic TTL from `<service>.<public_domain>` to `public_ip`: an `A` record
for an IPv4 address, an `AAAA` record for an IPv6 one. holo creates it before
the containers start, so Caddy can get its certificate at once. It creates
nothing when the name already has a `CNAME` or a record of that type. When
that record points elsewhere, or is proxied, holo warns and leaves it
alone. Each record holo creates has the comment
`holo: stack=<stack> service=<service>`, the stack directory name and the
service name. This marker is how holo knows its own records.

**What holo deletes.** holo deletes a record only when all of these hold:

- its comment is exactly this stack's marker;
- the service is no longer direct: it has another `holo.ingress`, it is
  disabled, or its directory is removed;
- no other registered stack has a directory of that name, with or without
  its `compose.yml`;
- this stack has no directory of that name without its `compose.yml`, such
  as one being restored;
- it is an `A` or `AAAA` record that is not proxied, named
  `<service>.<public_domain>`, and it points at `public_ip`.

holo reads the record again right before the delete. It keeps the record
unless its comment and name are still as listed, it is still an `A` or
`AAAA` record that is not proxied, and it still points at `public_ip`. A
change made in the moment between that read and the delete is not seen. holo never changes a record, and never deletes a
record that lacks its marker, has another stack's marker, or points at
another address. A service with a Compose profile that is not active still
counts as direct, so its record stays. When holo cannot read the stack with
every profile, it deletes only the records of services in the active
configuration that are not direct there, and warns when it keeps a record
for this reason.
`up` deletes the records of removed and disabled services after
`docker compose up -d` succeeds. `down` keeps the records of direct
services, and deletes those of disabled and removed services after the
stack stops. `up` and `down` of several stacks handle each stack on its own. A
service that moved to another registered stack keeps the record of the old
stack.

**Switching to the tunnel.** Change `holo.ingress: direct` to `public` or
`private`, then run `holo docker up`. holo deletes the record right before
`docker compose up -d`, so that Dockflare can create its `CNAME` when the
container starts. If the container is not recreated, restart it or start a
reconciliation in Dockflare, as the log line says. Run `holo docker up`
before `holo docker access`: only `up` deletes the record. When the name
still has an address record that holo may not delete, such as one you made
by hand, `up` warns that it blocks Dockflare's `CNAME`: delete it, then
restart the service or start a reconciliation in Dockflare.

**Switching to a direct route.** Change `holo.ingress` to `direct`, then run
`holo docker up`. The name may still have Dockflare's `CNAME`, which holo
never changes. holo warns, and Dockflare deletes its record when you delete
the rule in Dockflare's UI or when its grace period ends (8 hours by
default). The next `holo docker up` then creates the record. Until then, the
name still reaches the tunnel. holo's Dockflare template runs cloudflared on
its own (external mode), and there the UI's delete removes the `CNAME` and
the Access application but leaves the route in the tunnel until Dockflare
next updates the tunnel. Nothing reaches that route once the `CNAME` is gone.
Dockflare's API removes the route too:
`POST /api/v2/rules/<hostname>%7C/force-delete`, with Dockflare's master
API key as a bearer token.

**Problems.** A DNS problem never fails `up` or `down`: holo warns, names
the step, and goes on. Each DNS step stops after 10 seconds. For a stack
without direct services, a token without DNS permissions logs only at
`debug`.

**Limits.** holo leaves these records for you:

- the old records after you rename a stack directory, change `public_ip`
  or change `public_domain`;
- the record of a direct service that sets its own `holo.caddy` labels:
  holo does not know its hostname, so it creates none, and keeps a marked
  one while the service is direct;
- the hostnames of a service with its own `dockflare.*` labels, which holo
  does not check for blocking records;
- the record of a moved service that is disabled in its new stack, through
  `down`;
- the records of a stack without `.holo-stack` and without a base
  `compose.yml` whose last service directory is removed: holo sees an empty
  directory, such as a mount point that is down, and deletes nothing. The
  next `holo docker up` of a stack with a service writes the marker.

holo may also delete a record you still need:

- the record of a service that drops `holo.ingress: direct` but keeps its
  own `holo.caddy` labels, so Caddy still serves its name.

The first DNS step of `up`, before the containers start, has 10 seconds for
all its requests: the zone, holo's own records, then a check and maybe a
create per direct route, and a check per tunnel route. On a slow API, or
with many routes, the last of these run out of time and warn; the next
`up` tries them again.

Two hosts behind one public address, with stacks of the same directory
name, cannot tell their records apart and can delete each other's. An
unregistered stack shares its marker with any other stack of the same
directory name, as it already shares its Compose project name. A service
that moved to an unregistered stack loses its record until that stack's
next `up`. Dockflare overwrites any `CNAME` at the name of a tunnel route,
also one that points at another host's tunnel.

**Updating.** A token made for `holo docker access` before this release lacks
`Zone: DNS: Edit`. Add it in the Cloudflare dashboard, or `up` warns on each
run of a stack with direct routes. `holo update` raises the Caddy template to
version 3. Its socket proxy gets a [healthcheck](#healthchecks-of-the-templates),
so the next `holo docker up` recreates the proxy.

#### What a direct route exposes

- **No login.** A direct route is outside every Cloudflare Access
  application, also a `*.<public_domain>` one. Moving a service from
  `private` to `direct` removes its login, so the service must protect
  itself. Its hostname also appears in public certificate logs.
- **The host's address.** The DNS-only record points at the host's public
  address, which a tunnel route keeps hidden. Anyone can look it up and
  reach the host's other open ports too.
- **Labels from any image.** Caddy reads `holo.caddy` labels from every
  container on the host, also outside `direct_network`, and Docker copies an
  image's labels onto its containers. So any container or image you run on
  the host can add or change any site, also another service's route, and
  set Caddy's global options, such as its admin API or ACME account. It does
  so with Caddy's own access: it could publish Caddy's data folder, with the
  certificate keys, or the Docker proxy. Run only
  images you trust on a host with the Caddy service, and never put a secret
  in its environment. Dockflare's labels carry the same trust.
- **Shared networks.** With `direct_network` equal to `tunnel_network` or to
  `docker_network`, Caddy shares that network with its services, and can
  reach all of them. Keep the default to keep them apart.

### Dockflare: `holo docker new --template dockflare`

The `dockflare` template sets up everything that serves tunnel routes, as one
service with four containers:

- **Dockflare** in external mode: it turns the routes' labels into a
  Cloudflare tunnel configuration, and starts no containers itself. Its data,
  including its encrypted configuration and the key for it, lives in
  `${HOLO_DATA_DIR}/<name>`, so a backup of `data_dir` covers it.
- **Redis**, a cache for Dockflare that saves nothing.
- **A Docker socket proxy**
  ([wollomatic/socket-proxy](https://github.com/wollomatic/socket-proxy)).
  It lets only Dockflare connect, and allows only ping, version, events, the
  container list and container inspect. Every other request is refused,
  including container logs, file archives and every write.
- **cloudflared**, which runs the tunnel and carries the
  [controller label](#tunnel-controllers).

Redis and the proxy sit on a network with no route outside the host.
Dockflare shares no network with the services on `docker_network` or
`tunnel_network`. Only these reach its web UI: cloudflared, for the
[UI route](#reaching-the-ui-through-the-tunnel); Redis and the socket proxy,
on their internal network; and the host itself at `127.0.0.1:5000`,
including containers that use the host's network.

Setup:

1. In the Cloudflare dashboard, create a tunnel (Zero Trust > Networks >
   Tunnels, connector type cloudflared). Keep its token and its tunnel ID.
2. Set the domain, create the service, and store both values. `holo env set`
   asks for each one without echoing it:

   ```sh
   holo config set public_domain example.com
   holo docker new dockflare --template dockflare
   holo env set TUNNEL_TOKEN
   holo env set TUNNEL_ID
   ```

3. Make `${HOLO_DATA_DIR}/dockflare` owned by `uid`:`gid`. holo creates a
   missing directory as the user who runs holo, and never changes an owner.
   So after a deploy with `sudo`, or a restore, run
   `chown -R <uid>:<gid> <data_dir>/dockflare`. Otherwise Dockflare cannot
   save its configuration.
4. Run `holo docker up`. The wizard's port is host-only on Docker Engine
   28.0.0 or newer; see the Limits below for older engines.
5. Finish the setup wizard right away. Whoever reaches it first sets up
   Dockflare, and you type your Cloudflare API token into it. The wizard
   listens on `127.0.0.1:5000` on the host only. From another machine, use
   `ssh -L 5000:127.0.0.1:5000 <host>` and open `http://127.0.0.1:5000`.
   Once the wizard has your Cloudflare API token, Dockflare publishes the UI
   at `https://dockflare.example.com`, behind its own login
   ([the UI route](#reaching-the-ui-through-the-tunnel)).

**The domain is required.** Dockflare publishes routes under
`public_domain`, its own UI among them. `holo docker new --template
dockflare` refuses to create the service until `public_domain` is set. If
you unset it later, `holo docker up`, `config` and `down` stop at the infra
stack, with a hint that names `holo config set public_domain`.

**The variables are required.** Until `TUNNEL_TOKEN` and `TUNNEL_ID` are both
stored, `holo docker up`, `config` and `down` stop at the infra stack, with
a hint that names `holo env set`. If you remove one later, for example while
replacing a token, `down` stops too. To recover, store any value again with
`holo env set`, then run `holo docker down infra`.

Limits:

- The template publishes the UI on `127.0.0.1` only. Docker Engine before
  28.0.0 can still let other hosts on the same Layer 2 network reach a port
  published on `127.0.0.1`. Use Docker Engine 28.0.0 or newer, or block such
  traffic with the host's firewall.
- `holo docker new` checks only the service name against other registered
  stacks, not `<name>-redis`, `<name>-socket-proxy` and `<name>-cloudflared`.
- The tunnel token is in cloudflared's environment. Anyone who can run
  `docker inspect` on the host can read it, and so can Dockflare, through the
  proxy's inspect calls.
- The socket proxy runs as `65534` with the socket's group, [`docker_gid`](#host-preferences-holo-config), which holo
  detects on a usual rootful host. Where it cannot, Compose stops with
  `run holo config set docker_gid <gid>`. A service created before this
  change keeps `user: "0:0"` until you edit it.
- The image tags are pinned. A newer holo that updates them updates the
  template's version too, and `holo update` rewrites the service file. To use
  other tags before that, set `image:` in `compose.local.yml`.

#### Access groups

A route names its Access group by its ID in Dockflare, such as
`authenticated-default`. If Dockflare cannot find that group, or a call to
Cloudflare's Access API fails, Dockflare still publishes the route, but
without Access, so anyone can reach it. That holds for the built-in groups
too: Dockflare creates `authenticated-default` only when it can read your
account's email and the one-time PIN login is set up. Before a private route
uses a group, check in Dockflare's UI that the group exists and admits the
right people. A group in Dockflare's UI still does not prove that Cloudflare
protects the route, because Dockflare keeps the group even when the API call
for the route fails. So open the route in a private browser window, and
expect the Cloudflare Access login.

#### Reaching the UI through the tunnel

After the setup wizard, this is the way to reach Dockflare's UI. The
template turns on a route for it at `<name>.<public_domain>`, such as
`dockflare.example.com`. The route uses the Access group
`public-default-bypass`, so anyone can reach Dockflare's own login page,
and only Dockflare's username and password protect the UI. Nothing else is
needed.

To make the route private, put it behind Cloudflare Access.
`holo docker access` does that through the Cloudflare API, and then checks
that Cloudflare asks for a login:

```sh
holo env set CLOUDFLARE_API_TOKEN
holo docker access dockflare --email me@example.com
```

**The token.** Create a Cloudflare API token (My Profile > API Tokens) for
the account of your zone, with these permissions:

- `Zone: Zone: Read`
- `Zone: DNS: Edit`, for the [DNS records](#dns-records) of direct routes;
  `holo docker access` does not need it
- `Zone: Access: Apps and Policies: Read`
- `Account: Access: Apps and Policies: Edit`
- `Account: Access: Organizations, Identity Providers, and Groups: Read`

holo reads `CLOUDFLARE_API_TOKEN` from its environment first, then from
`holo env`. It sends the token only to `https://api.cloudflare.com`. Like
every `holo env` variable, the token is also passed to `docker` and to
plugins. This is a different token from the one you type into Dockflare's
setup wizard.

**Options.**

- `--email <address>` (required, repeatable): who may log in.
- `--login <name>` (repeatable): the login method to offer, by its name or
  type in Cloudflare Zero Trust, such as `google` or `github`. Without it,
  holo offers every login method of the account. Add login methods in
  Cloudflare Zero Trust first.
- `--group <id>`: take the route's policy from a Dockflare access group
  that you made in Dockflare's UI, so Dockflare shows the group's name for
  the route; see [Using a Dockflare access group](#using-a-dockflare-access-group).
  The group sets the login methods, so it cannot be used with `--login`.
- `--check`: run only the checks below and change nothing. When the route
  is on, it also checks the login and logs `verified`; otherwise it logs
  `not verified`. Run it again after a Dockflare image update.
- `--yes`: make every change without asking. Without it, holo asks before
  each change, and needs a terminal.

**What it does.**

1. It checks, and changes nothing yet:
   - the service is an enabled, unedited service from the Dockflare
     template, and its `compose.local.yml` sets no other `dockflare.*`
     label;
   - `public_domain` is set, and the zone that holds the hostname is
     `public_domain` or one of its parents. holo logs the zone's name and
     ID, and the account ID;
   - the token is active, and the account has Cloudflare Zero Trust and at
     least one login method;
   - every Access application of the account and the zone that covers the
     hostname is safe. holo stops at an application that covers a path,
     uses another wildcard, is not self-hosted, makes a path public,
     bypasses Access for preflight requests, lets a WARP session count as a
     login, or admits anyone other than the given emails.
2. It logs its plan. If there is no Access application for
   `*.<public_domain>`, it asks to create one that admits only the given
   emails. This is the backstop: Cloudflare then asks for a login on every
   first-level subdomain of `public_domain` that has no Access application
   of its own, whatever Dockflare does. **This changes access for your other
   subdomains too:** one without its own application now asks for a login.
   A route with its own application, such as a public route with
   `public-default-bypass`, keeps that one. An existing backstop must
   already admit only the given emails.
3. It asks to write the route's labels into the service's
   `compose.local.yml` and deploy the stack. The labels turn the route on
   and give Dockflare a policy that allows only the given emails, so those
   addresses are stored in that file. With `--group`, the labels name the
   group instead, and no address is stored. Before the deployment, holo checks the
   resolved Compose configuration: the route's labels are exact, no other
   service routes to the UI, and port 5000 is published on `127.0.0.1`
   only.
4. It deploys as `holo docker up` does, then checks for up to 3 minutes
   that `https://<hostname>/` redirects to your Cloudflare Access login, and
   for up to 2 minutes that Dockflare's Access application for the hostname
   admits only the given emails through the chosen login methods.

If any step after the deployment started fails, holo stops the Dockflare
container, puts `compose.local.yml` back as it was (unless something else
changed it during the run), and says what it confirmed. If it cannot
confirm the stop, it says so; then run `docker stop dockflare`.

Running it again is safe: it leaves labels that are already set, reuses a
safe backstop, and checks everything again.

**Before you run it:**

- The token must see every zone and every Access application of the
  account. holo can only judge what the token shows it.
- Nobody else should change Access applications, or the stack's Compose
  files, while it runs. holo resolves the configuration again after the
  deployment, and stops the UI if it changed.
- With `--group`, nobody should edit that group in Dockflare's UI while it
  runs. holo reads the group again while it waits, and stops the UI if it
  changed.
- An Access application that already covers `dockflare.example.com` exactly
  must already be what holo would make. Otherwise holo stops and asks you
  to delete it first. The one exception is Dockflare's own application,
  `DockFlare-dockflare.example.com`, such as the public one of the
  template's route: Dockflare replaces its policies from the new labels, so
  holo deploys and then waits, within the times above, until the route asks
  for the Access login and the application admits only the given emails.
- Never turn off Dockflare's own password login (see the security notes).

**Doing it by hand.** Without the command:

1. In Cloudflare Zero Trust (Access > Applications), add a self-hosted
   application for `*.example.com` that admits only you. This is the
   backstop described above. The wildcard covers one level only, so
   `dockflare.example.com` but not `a.b.example.com`. Do not give Dockflare
   a wildcard route for `*.example.com`, because Dockflare would then take
   over this application.
2. In the same list, check that no other application covers
   `dockflare.example.com` or one of its paths. A more specific application
   wins over the wildcard, so one that bypasses Access would open the UI.
3. In Dockflare's UI, check that the Access group `authenticated-default`
   exists and admits your email address.
4. Give the route that group:

   ```sh
   holo docker override dockflare --label dockflare.access.groups=authenticated-default
   holo docker up
   ```

5. Open `https://dockflare.example.com` in a private browser window. You must
   get the Cloudflare Access login first, and the Dockflare UI only after you
   log in. If you get the Dockflare UI without a login, stop the route at
   once (below).

**Single sign-on.** To log in through an identity provider such as GitHub or
Google, add the provider in Cloudflare Zero Trust, then pass it with
`--login`, for example
`holo docker access dockflare --email me@example.com --login github`. The
route does not use `dockflare_private_group`, so changing that preference
never changes who reaches Dockflare's UI.

**Turning it off.** Run
`holo docker override dockflare --label dockflare.enable=false` and
`holo docker up`. Dockflare removes the route only after its grace period,
which the setup wizard sets (8 hours unless you change it). Until then the
route stays up, with its Access application.

**Stopping the route at once**, for example after a failed check. Rely on
Cloudflare Access, not on Dockflare: deleting the route in Dockflare's UI
does not remove it from the tunnel in external mode, and a restarted
Dockflare can publish a rule again from its saved state until its grace
period ends.

1. Run `docker stop dockflare`. While Dockflare is stopped, the route reaches
   nothing. Your other routes keep working, because the tunnel's
   configuration lives in Cloudflare. Leave Dockflare stopped until step 3 is
   done.
2. Turn the label off with
   `holo docker override dockflare --label dockflare.enable=false`.
3. In Cloudflare Zero Trust (Access > Applications), make sure that
   `dockflare.example.com` asks for a login: find the application that covers
   it or one of its paths, and fix or delete one that bypasses Access or
   admits too many people, so the wildcard backstop applies. Then delete `dockflare.example.com` from the tunnel's public
   hostnames, and its DNS record if one is left.
4. Run `holo docker up`. Dockflare may publish the rule again until its grace
   period ends, but Access now protects it. Check in a private window that
   `https://dockflare.example.com` gives the Access login or no page at all,
   never the Dockflare UI. If it does give the UI, stop Dockflare again, and
   repeat step 3.

holo plans nothing for this route: Dockflare reads the labels on its own
container. So holo logs no route for it, adds no `holo.ingress.hostname`
label, and never puts Dockflare on `tunnel_network`. Do not add
`holo.ingress` to the Dockflare service.

**Security notes:**

- Never turn off Dockflare's own password login. On the template's public
  route it is the only protection, and behind Access it is the second
  layer. The UI holds your Cloudflare API token, and it can read
  every container's environment through the socket proxy.
- Keep the wildcard Access application for `*.example.com`. It is the
  backstop for any route that ends up without its own Access application. Dockflare's
  README calls these zone-level defaults.
- Give the Cloudflare API token only the permissions that
  [Dockflare's README](https://github.com/ChrispyBacon-dev/DockFlare/blob/v3.1.6/README.MD)
  lists for version 3.1.6: `Account:Cloudflare Tunnel:Write`,
  `Account:Account Settings:Read`, `Account:Access: Apps and Policies:Write`,
  `Account:Access: Organizations, Identity Providers, and Groups:Write`,
  `Account:Access: Service Tokens:Write`, `Zone:Zone:Read` and
  `Zone:DNS:Write`. Its optional email features need more.
- A hostname used before can bring back an old route. The setup wizard
  starts again whenever the data directory is empty, but routes and Access
  applications live in Cloudflare. Before you reuse a tunnel with an empty
  data directory, delete the old `dockflare.example.com` hostname from the
  tunnel, and its Access application.

#### Using a Dockflare access group

Dockflare's list of rules shows a route's policy by its group name, such as
"Authenticated SSO", only when the route uses an access group. With the
custom policy that `holo docker access` writes by default, it shows
"Custom". To show a group instead:

1. In Dockflare's UI (Access Policies, Create New Group), make a group with
   your email addresses and, if you want, login methods. Note its group ID,
   such as `sso`.
2. Run `holo docker access dockflare --email me@example.com --group sso`.
   Give the same emails as the group: holo checks the group against them.

holo then works as above, with these differences:

- **It reads the group from Dockflare's own state**, read-only, before it
  changes anything: `state.json` in the service's data directory
  (`<data_dir>/dockflare`), which Dockflare writes when you finish its setup
  wizard. It reads only that group and Dockflare's rule for the route. It
  stops if the group allows anyone other than exactly the given emails, has
  a rule other than email addresses and login methods, or requires two login
  methods in one policy (nobody could log in). It also stops if the route's
  policy was set in Dockflare's UI, which makes Dockflare ignore the labels,
  or if Dockflare's rule names an Access application that does not cover the
  route.
- **The login methods come from the group.** A group without login methods
  offers every login method of the account.
- **The labels name the group:** `dockflare.access.groups` is the group ID,
  and the three custom policy labels are empty.
- **After the deployment it also waits** until Dockflare's state shows the
  group applied to the route's Access application.

A route can move between the custom policy and a group in either direction
without deleting its Access application: run the command with or without
`--group`. The existing applications must already pass the checks with the
new login methods, though. For example, a route and backstop that offer
Google and the one-time PIN cannot move straight to a group that requires
Google only: holo stops before any change, and you first narrow them, or
delete the route's application, in Cloudflare Zero Trust. Running `--check --group` on a route that still uses the custom
policy logs the label changes and `not verified`.

**A group is shared.** Every route that uses the group gets its policy, so
editing the group in Dockflare's UI changes who reaches all of them. Run
`holo docker access dockflare --email <you> --group <id> --check` after you
edit it. Dockflare also keeps a group with one policy as a reusable
Cloudflare policy, `DockFlare-AccessGroup-<id>`, that other hosts on the same
Cloudflare account may use too. When the route deploys, Dockflare overwrites
that policy with this host's copy of the group, and holo does not prevent
this. Keep the group the same on every host that shares it.

**Limits.** One group per route; groups with IP, country, email-domain or
service-token rules are refused; the template's data directory must stay
bound to `/app/data`, and `STATE_FILE_PATH` must not be set.

#### Updating from template version 4

`holo update` rewrites an unedited version 4 file to version 5. Version 5
adds a [healthcheck](#healthchecks-of-the-templates) to each service, and
starts cloudflared and the socket proxy with the flags the checks need. The
next `holo docker up` recreates all four containers, so every tunnel route
drops for a moment. An override of `command` in `compose.local.yml`
replaces the whole list, so copy the new flags into it.

#### Updating from template version 3

`holo update` rewrites an unedited version 3 file to version 4. Version 4
turns the UI route on and makes it public, behind Dockflare's own login.
What the next `holo docker up` does depends on `compose.local.yml`:

- **No route labels.** The route goes up at `dockflare.<public_domain>` with
  `public-default-bypass`. To keep it off, first run
  `holo docker override dockflare --label dockflare.enable=false`.
- **Only `dockflare.enable: "true"`**, from the steps of version 3 that
  turned the route on by hand. The route moves from `authenticated-default`
  to `public-default-bypass`, so it becomes public. To keep it private, first
  run
  `holo docker override dockflare --label dockflare.access.groups=authenticated-default`.
- **Labels from `holo docker access`.** They set the policy and win over the
  template's, so the route stays as it is.
- **`public_domain` unset.** `holo docker up`, `config` and `down` stop for
  the whole stack until you run `holo config set public_domain <domain>`.

#### Updating from template version 2

`holo update` rewrites an unedited version 2 file to the current version,
so the notes for version 3 above apply too. The next `holo docker up`
recreates Dockflare and cloudflared, so every tunnel route drops for a moment
while cloudflared restarts. Dockflare keeps its data.

Before the first `holo docker up` with version 3, check these cases, which
need a hand-written override or tunnel rule:

- **A tunnel rule to `<name>:5000`.** Version 3 lets cloudflared reach the UI
  even while the route is off, so such a rule starts to work. While version 2
  still runs:
  1. Remove the rule where it comes from, or Dockflare publishes it again: a
     manual rule in Dockflare's UI, or the `dockflare.*` or `holo.ingress`
     labels of a container. Apply a label change with `holo docker up`, so
     the running container loses the labels too.
  2. Wait until Dockflare has dropped the rule after its grace period. Then
     delete any entry left in the tunnel's public hostnames in the Cloudflare
     dashboard, including one made there by hand: no hostname may point to
     `<name>:5000`.

  If you cannot wait, first add the wildcard Access application and make the
  checks of [Reaching the UI through the tunnel](#reaching-the-ui-through-the-tunnel),
  steps 2 and 3, so that Access protects the rule.
- **`network_mode` in an override of `<name>-cloudflared`.** Version 3 lists
  networks for cloudflared, and Compose refuses both together. Remove it.
- **Networks in an override of `<name>-cloudflared`.** Compose merges them
  with the template's, so cloudflared now also joins `default` and
  `<name>_egress`.
- **`dockflare.*` labels in an override of `<name>`.** They merge with the
  template's. With `dockflare.enable: "true"`, indexed routes such as
  `dockflare.0.hostname` now come with the template's route to the UI. A
  singular `dockflare.access.group` loses to the template's
  `dockflare.access.groups`, so set `dockflare.access.groups` instead.
- **`holo.ingress` and `holo.port` in an override of `<name>`**, from the
  advice of version 2. holo now plans no route from them, because the
  template's own `dockflare.*` labels win, but it still puts Dockflare on
  `tunnel_network`. Remove both, and use the UI route above.

### Autoheal: `holo docker new --template autoheal`

Docker restarts a container when it exits, but not when its healthcheck
says `unhealthy`. [autoheal](https://github.com/willfarrell/docker-autoheal)
does that, for containers that carry its label.

```sh
holo docker new autoheal --template autoheal
holo config set autoheal_label autoheal
holo docker up
```

- **The label.** While `autoheal_label` is set, holo gives every service of
  every stack the label `<autoheal_label>: "true"` when it deploys. Setting,
  unsetting or renaming the preference changes every service, so the next
  `holo docker up` of each stack recreates its containers. The autoheal
  service needs the preference, so disable it with `holo docker disable
  autoheal` before you unset it.
- **Opting out.** A service that sets the label itself keeps its own value:
  `holo docker override web --label autoheal=false`. For a helper service of
  a template, name it:
  `holo docker override dockflare --compose-service dockflare-redis --label autoheal=false`.
- **Only containers with a healthcheck** are ever restarted. holo does not
  check which services have one. The built-in templates have them; see
  below. For your own services, add a `healthcheck` to their `compose.yml`.
- **The template** runs autoheal as `65534:65534`, read-only and without
  capabilities. It reaches Docker only through a socket proxy that allows
  two calls: the container list and a restart. So it can restart any
  container on the host, but read or change nothing else. Both sit on an
  internal network with no way out, so webhook notifications need a network
  of your own in `compose.local.yml`.
- autoheal publishes no versioned image, so the template pins `latest` by
  its digest, and a template update moves it. Version 2 of the template
  gives the socket proxy a healthcheck.

#### Healthchecks of the templates

Each check runs every 30 seconds and may take 10. Three failures in a row
make a container `unhealthy`, and failures in the first 60 seconds after a
start don't count.

| Service | Healthy when |
| --- | --- |
| Dockflare | it answers `/ping` on its port 5000 |
| `<name>-redis` | `redis-cli ping` gets `PONG` |
| `<name>-cloudflared` | the tunnel has a connection to Cloudflare (`cloudflared tunnel ready`, against its metrics on `127.0.0.1:20241` inside the container) |
| each `<name>-socket-proxy` | the proxy can open the Docker socket (its own `/healthcheck`, against `127.0.0.1:55555` inside the container) |
| Caddy | no check: its image holds only `caddy`, and its admin API is off, so nothing can ask it |

The extra addresses listen inside their own container only. The proxies'
allow-lists don't change.

### Several stacks: `holo stack`

Each stack is its own directory and Compose project. holo works only on
registered stacks, which you then name:

```sh
holo stack new media                # creates <stacks_dir>/media and registers it
holo stack add tools                # registers <stacks_dir>/tools, which exists
holo stack add /srv/web --name web  # an absolute path; a relative one is refused
holo stack ls
holo stack rm media                 # unregisters; files are left alone
holo stack disable media            # `holo docker up` skips it until enabled
holo stack enable media
holo docker up media tools          # these stacks, in this order
holo docker down                    # every registered stack
```

`stacks_dir` defaults to `~/holo`. `holo stack new` creates the stack folder
with only the marker `.holo-stack`. Its name uses lowercase letters, digits,
`-` and `_`, because it is also the Compose project name. Until the stack
has a service, `holo docker up` skips it with a note. `holo stack add` takes a
folder that has a service, a base `compose.yml` or the marker, and writes the
marker.

Without a stack name, `up`, `down`, `config` and `ls` run for every
registered stack, one after another, and stop at the first failure: `infra`
first (last for `down`), then the others in name order. With several stacks,
`ls` prints each service as `<stack>/<name>`. Registered stacks are stored in the `[stacks]`
table of the config file. Stacks share `docker_network`,
`tunnel_network`, `direct_network` and `data_dir`, so a service name must be unique across
registered stacks: on a shared network the same name would resolve to both
containers. `holo docker new` refuses a name that another registered stack
uses, and `holo docker up` and `config` warn about such names in existing
stacks.

`holo stack disable <name>` parks a stack: it writes a `.disabled` file in the
stack folder and changes nothing else, so its containers keep running until
you run `holo docker down <name>`. Without stack names, `holo docker up` and
`config` skip a disabled stack with a note, and `down` still stops it.
`holo docker up <name>` refuses a disabled stack. Each service keeps its own
enabled state. `holo stack enable <name>` brings the stack back, and
`holo stack ls` shows each stack as `enabled` or `disabled`.

**Shared hosts.** Everyone on one Docker shares its Compose project names, so
two users' stack folders named `media` are one project. Before `up` and
`down` change Docker, holo checks the project's containers and refuses
when one comes from another folder, naming it. Give your stack another
folder name (`holo stack rm`, move the folder, `holo stack add`), or set
`name:` in its `compose.yml`. If the other folder is an old copy of your
stack, run `docker compose -p <project> down` first. A host has one infra
stack, so only one user keeps it.

### The infra stack

The stack named `infra` holds the host-wide services: the ones from the
`dockflare`, `caddy` and `autoheal` templates, with their helpers such as
the socket proxies, Redis and cloudflared. Each runs once per host and
serves every stack.

- `holo docker new <name> --template <template>` puts the service in
  `infra`. When `infra` is not registered, it creates `<stacks_dir>/infra`
  and registers it, as `holo stack new infra` does. Naming another stack in
  the address is refused.
- A host has one service of each of these templates. A second one is
  refused, also while the first is disabled.
- `holo docker up` runs `infra` first, so the tunnel and the proxy run
  before the apps that use them, and `holo docker down` stops it last.
- `holo docker up` and `holo docker access` refuse a stack other than
  `infra` that holds an enabled service from one of these templates, and
  say how to move it. `holo docker config` warns, and `holo docker down`
  works as before.

Your apps belong in other stacks. `holo docker new <name> --image <image>`
never picks `infra` by itself; name it, as in `infra/<name>`, only when you
mean it.

### Moving to the flat layout and the infra stack

Before this version, services lived in `core/<name>` and `app/<name>`, and
template services could live in any stack. holo now refuses a stack that
still has a `core/` or `app/` folder, with a hint to move its services. Move
each stack once:

1. In each stack, move every service folder from `core/<name>` or
   `app/<name>` up one level to `<name>`, then remove `core/` and `app/`.
   The stack keeps its Compose project, so its containers stay.
2. Run `holo docker down <stack>` for each stack that holds a Dockflare,
   Caddy or autoheal service. Do this before you move those folders, because
   their containers and networks have fixed names.
3. Run `holo stack new infra`, and move the Dockflare, Caddy and autoheal
   folders into `<stacks_dir>/infra/`. Unregister a stack that is now empty
   with `holo stack rm`.
4. Run `holo update`, which rewrites the template files, then
   `holo docker up`. It starts `infra` first and writes `.holo-stack` into
   the stacks that lack it.

Data in `data_dir`, `compose.local.yml` overrides, container names and
networks stay the same, and no DNS record changes. Compose recreates a
container whose configuration names a path relative to its service folder.
The Dockflare Redis container starts with a new anonymous volume, which
holds only a cache; the old one stays. `docker volume ls -f dangling=true`
lists it among any other unused volumes: remove only that one, with
`docker volume rm <id>`.

### Adopting an existing stack

A stack that already uses this layout needs no changes beyond matching
preferences. For example, if its containers share a pre-created network named
`edge`, run `holo config set docker_network edge`; holo then generates that
network instead of `holo`. The Compose project name still comes from the stack
directory, existing `.env` variables keep working because holo only adds
`HOLO_*` variables, and with the default `data_dir` of `/opt`, bind mounts
under `/opt` are prepared as before. Run `holo docker config` to check the
result before `holo docker up`.

holo needs Docker Compose v2.20.3 or later, the first version Docker documents
for `include`. Every such version supports `!reset` in a local override;
`!override` needs v2.24.4 or later.

**Upgrading to local overrides.** holo now loads any `compose.local.yml` in a
service directory. Before upgrading, rename or remove such files that are not
meant for holo, for example ones kept for local development.

## Terminal UI

Run `holo tui` in a terminal with at least 60 columns and 16 rows. The
screen shows registered stacks, their services, and container state. It
refreshes every three seconds. Press `r` to refresh now.

Use the arrow keys to move and Tab to switch panes. Press Space on a
service to enable or disable it. Press `c` to validate the selected stack,
`u` to bring it up, or `d` to bring it down. Press `y` to confirm an up
or down command. Press `v` to check for updates.

Press `:` to find a command and fill in its arguments. Commands that need
the terminal, such as the override editor and `holo env set`, return to the
screen after you press Enter.

The output pane shows command progress and the result. Press Ctrl-C to
interrupt a command running in the pane, and Ctrl-C again to stop it at
once. Press `?` for all keys and `q` to quit.
Set `NO_COLOR=1` to use the screen without color.

## Back up and restore a host

Run these commands with the [static release binary](#install) and a local
Docker daemon. The helper container runs the same binary as root to read and
write app files that belong to other users.

```sh
holo backup create --dry-run
holo backup create
holo backup create media/plex --exclude '/cache/'
holo backup ls
holo backup verify latest
holo restore latest media/plex --dry-run
holo restore latest media/plex
```

The example address assumes that you registered a stack named `media` with
a service named `plex`. You can use the service name alone when it identifies
the app. Use a real directory at `<data_dir>/<name>` for each app. Backup
includes disabled services when they have a data folder. It reports named volumes and bind
sources under `data_dir` that lie outside the app folders.

### Backup runs

Each run contains a full copy of the selected apps, the configuration, and
the stacks. The default destination is `$HOME/holo-backups`.
Set `backup_dir` to use another directory. Keep it outside `data_dir`, the
registered stacks and the configuration directory.

```text
<backup_dir>/<YYYYMMDDTHHMMSSZ>/
  manifest.toml
  holo.tar.zst
  apps/
    plex.tar.zst
```

The run name uses UTC. The manifest lists the files, modes, hashes and
failures. `holo.tar.zst` contains the configuration, any stored variables
from `env.toml`, and every registered stack. It includes local Compose
overrides and leaves out the generated `compose.auto*.yml` files. holo
reports unreadable stack files in the manifest.

Run directories use mode 0700 and their files use mode 0600. Keep copies
private because they contain secrets. Use `holo backup ls` to see which runs are available. Remove unwanted run directories yourself to free space.
holo keeps interrupted runs with a `.partial` suffix. `latest` selects the
newest finished run, which can contain failed apps.

### Backup modes

A snapshot records a filesystem at one moment. A btrfs snapshot captures
the state after a power cut. A database can use its journal to recover when
it starts from that state.

To use snapshots, install `btrfs-progs` on the host. If `/srv/storage`
is a btrfs mount and `/srv/storage/apps` is a new path, create the
subvolume and give your user ownership.

```sh
sudo btrfs subvolume create /srv/storage/apps
sudo chown "$(id -u):$(id -g)" /srv/storage/apps
```

If you already have app data, move it into the subvolume while those apps
are stopped. Set the path in holo.

```sh
holo config set data_dir /srv/storage/apps
```

Edit the existing entry for the btrfs filesystem in `/etc/fstab`. Add
`user_subvol_rm_allowed` to its options and keep your other mount options.
This example uses a filesystem labeled `example-data`.

```fstab
LABEL=example-data /srv/storage btrfs defaults,user_subvol_rm_allowed 0 0
```

Reboot to apply the mount options. Run `holo backup create --dry-run` to
see whether holo can use a snapshot. The dry run can regenerate the
Compose files that holo uses to read backup labels.
See the [btrfs mount options](https://btrfs.readthedocs.io/en/latest/ch-mount-options.html).

When the host supports snapshots, holo makes one read-only snapshot and
uses it for the apps that it contains. Apps on separate mounts or
subvolumes use the stop-per-app mode. A deeper subvolume inside a snapshot
app fails that app. If holo cannot use a snapshot, it reports the reason
and stops containers per app. Before backup and restore, holo removes
stale snapshots in `data_dir` and stops if cleanup fails. A dry run
reports stale snapshots and leaves them in place.

In stop-per-app mode, holo stops the containers that have a writable bind
mount into the app folder. A bind mount exposes a host path in a container.
It stops containers that share a provider's network namespace first, then
starts those containers after the provider. The namespace is the
provider's network environment. A container that mounts all of `data_dir`
stays running. Use `--live` to read the app folders while the containers run.
A live backup can contain files from different moments.

### Backup rules

Put `backup.toml` next to an app's `compose.yml` to set its rules.

```toml
skip = false
exclude = ["/cache/", "*.tmp", "logs/**/debug.log"]
```

You can also set these labels on a Compose service that binds one app folder.

```yaml
labels:
  holo.backup.skip: "false"
  holo.backup.exclude: |
    /cache/
    *.tmp
  holo.backup.stop: "false"
```

The file and the labels can set `skip` to true. An explicit app address
overrides that choice. Use `holo.backup.stop: "false"` to keep a container
running during a backup. Restore stops containers that bind the app data
even when they have that label. Disabled services use their
`backup.toml` instead of Compose labels.

Use `--exclude` more than once to add patterns for a run. Patterns use
`.gitignore` syntax relative to the app folder. A name without a slash
matches at any depth. A leading slash starts at the app folder. A trailing
slash matches a folder. Use `**` to match across folders. Use `!` to keep a
path that an earlier pattern excludes. An excluded folder stays in the
archive as an empty folder, so `!` cannot keep a file inside it.

### Restore on a new host

Copy a finished run to the new host and install holo and Docker. Use the run
folder path if it is outside the new host's `backup_dir`.

```sh
holo restore /srv/backups/20261130T010000Z --dry-run
holo restore /srv/backups/20261130T010000Z
holo config
```

With no app addresses, restore writes the configuration and stacks first,
then restores the app data. Use `--config` for the configuration and stacks
alone or `--apps` for app data alone. A whole run or `--apps` skips failed
app archives, warns about each one, and exits with status 1 after restoring
the rest. If you name a failed app, the restore stops during its checks.
When the original stack was under
the default `stacks_dir`, holo can map it to the new home directory.
A full restore uses `data_dir` from the restored configuration. Set
`HOLO_DATA_DIR` for the command if you need a different path on the new host.
Set the target `uid` and `gid` before restoring if the containers use
different IDs from your user. Restore maps the recorded IDs to the target
IDs and keeps root and other owners. It skips the `security.selinux`
extended attribute so the destination host can apply its own SELinux labels.

If a configuration file or stack folder differs, restore stops during its
checks. Use `--overwrite-config` to keep the existing copy under a
`.replaced-<time>` name and install the archived copy. An app restore keeps
the previous app folder as `.<name>.replaced-<time>`. Use `--discard-old`
to delete it after the containers restart.

Review the restored host preferences before you deploy. When the host
preferences match the new host, run `holo docker up` to deploy the stacks.

## Plugins

`holo <name> [args...]` runs `holo-<name> [args...]` when `<name>` is not a
built-in command, like `git` and `cargo` subcommands. holo looks for the
plugin in two places:

1. A plugin installed with `holo plugin add`.
2. Otherwise, `holo-<name>` on `PATH`.

Plugins can be written in any language. They inherit the environment plus:

- the `HOLO_*` preferences listed above, and
- `HOLO_LOG`: holo's log level (`off`, `error`, `warn`, `info`, `debug` or `trace`).

holo exits with the plugin's exit code. Plugin names may contain only ASCII
letters, digits, `-` and `_`.

### Installing plugins: `holo plugin`

```sh
holo plugin add health example/holo-health   # install the latest release
holo plugin ls                               # name, repository and version
holo plugin rm health
```

holo keeps installed plugins in `~/.local/share/holo/plugins` (`$XDG_DATA_HOME` is honoured). Each plugin is a directory that holds its binary and a `release.toml` with the repository and version it came from. `holo update` keeps these plugins current.

If a plugin's directory is damaged, `holo plugin ls` lists the plugin as `broken`. `holo <name>` and `holo update` then fail for it, rather than run another program of the same name. Run `holo plugin rm <name>`, then `holo plugin add` again.

A plugin repository must publish releases in the same format as holo itself:
- a tag `vMAJOR.MINOR.PATCH`;
- an asset `holo-<name>-x86_64-unknown-linux-musl.tar.gz` that holds the binary `holo-<name>` at its top level;
- an asset `SHA256SUMS` with a `<sha256>  <asset name>` line for that archive.

The asset names must carry no version, so that the latest release is always found.

## Roadmap

- `holo server up`: host maintenance such as package updates.
- Backup upload, scheduling, retention and encryption.
- Community templates for `holo docker new`, for services that need more
  than the built-in template.

## Development

Tasks are defined in [mise.toml](mise.toml) and CI runs the same ones:

```sh
mise run check   # fmt, clippy, docs, typos, actionlint
mise run test
mise run deny    # advisories, licenses, bans, sources
mise run msrv    # build on the minimum supported Rust version
mise run build-musl  # build the static release target
mise run ci      # all of the above
mise run dist    # release archive and SHA256SUMS in dist/
```

`mise run test:docker` runs the tests in `crates/holo/tests/docker_real.rs` against a real Docker daemon. It creates and removes containers, images and networks on that host, so only the [docker.yml](.github/workflows/docker.yml) workflow runs it, on throwaway CI runners.

`build-musl` and `dist` need a C compiler for musl, because `ring` and `zstd` compile C code. On Debian or Ubuntu, install it with `sudo apt-get install musl-tools`.

**Releasing.** Set the new `version` under `[workspace.package]` in `Cargo.toml` through a PR. After it merges, tag that commit on `main` as `v<version>` and push the tag. [release.yml](.github/workflows/release.yml) checks that the tag matches the version, runs `mise run ci` and `mise run dist`, and publishes the archive and `SHA256SUMS` as a GitHub Release.

**Changing a template.** A managed file is rewritten only when its template's
version is newer. So every change to a file in
`crates/holo-docker/src/templates/` raises that template's version in
`Template::version`, and updates the pinned hash in the test
`template_versions_match_their_text`, whose failure says so. The new version
must keep existing services working: their data in `data_dir`, their
`compose.local.yml` overrides, and the names other services use to reach
them.

See [AGENTS.md](AGENTS.md) for the architecture and contribution rules.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
