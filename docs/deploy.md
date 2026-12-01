# Deploying stacks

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
| `holo docker access <service> --email <address> [--login <name> \| --group <id>] [--check] [--yes]` | Put a Dockflare service's UI route behind Cloudflare Access, then prove it (see [Dockflare](dockflare.md#put-the-ui-behind-cloudflare-access)) |

holo works only on registered stacks ([Several stacks](stacks.md#several-stacks-holo-stack)),
never on the current folder, so every command works the same from any folder.
`up`, `down`, `config` and `ls` act on the stacks you name, in that order, or
on every registered stack when you name none, with the
[infra stack](stacks.md#the-infra-stack) first (last for `down`). A `<service>` is its
name, such as `plex`, or, when two stacks have that name, `media/plex`. holo
finds it in whichever registered stack has it.

- **Generated files.** holo writes `compose.auto.yml` and
  `compose.auto.labels.yml`, and `compose.auto.ingress.yml` when a service
  gets a tunnel route (see below); keep `compose.auto*.yml` out of version
  control.
  `compose.auto.yml` sets the stack's default network to `docker_network` and
  includes every enabled service, sorted by path in byte order. A regular `.disabled` file in a service directory
  excludes it, and hidden directories are skipped.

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
  that label, set to `true` (see [Autoheal](autoheal.md)).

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
