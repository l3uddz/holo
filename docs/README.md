# holo docs

These pages tell you how to run Docker services on a host with holo. For a
new server, start with [Set up a host](host-setup.md). Otherwise start
with [Getting started](getting-started.md). Then read the page for the task
that you have.

## Pages

| Page | What it helps you do |
| --- | --- |
| [Set up a host](host-setup.md) | Prepare a new Debian or Ubuntu server with Docker, a btrfs `/opt`, BBR congestion control and the tools that holo uses, and check its btrfs space |
| [Getting started](getting-started.md) | Install holo, create a first stack and service, and deploy it |
| [Configuration](configuration.md) | Set host preferences with `holo config` and key settings with `holo env` |
| [Stacks](stacks.md) | Create, register, enable, and disable stacks, use the infra stack, share a host, and adopt a stack that you already have |
| [Deploying stacks](deploy.md) | Start, stop, check and list stacks, and learn what `holo docker up` does |
| [Services](services.md) | Add a service, change it on one host, and keep template files up to date |
| [Community templates](templates.md) | Create a service from a community template, change its answers, add a repository, and publish your own templates |
| [Networks](networks.md) | Understand per-stack network isolation and connect services across stacks with `holo.networks` |
| [Routes](routes.md) | Make a service reachable from the internet through the tunnel or through Caddy |
| [Dockflare](dockflare.md) | Set up the tunnel, reach its UI, and keep that UI safe |
| [Caddy](caddy.md) | Set up direct routes, manage their DNS records, and learn what they expose |
| [Autoheal](autoheal.md) | Restart containers whose healthcheck fails |
| [Terminal UI](tui.md) | See the stacks of a host on one screen, and run holo commands from it |
| [Coding agents](agents.md) | Let a coding agent change your stacks, with the rules and commands from `holo agent` |
| [Backup and restore](backup.md) | Back up a host, check that a backup is intact, and restore it on the same host or on a new host |
| [Updating holo](updating.md) | Update holo, its plugins, and its template files |
| [Upgrade notes](upgrade-notes.md) | Move an older host or service to the current version |
| [Plugins](plugins.md) | Run, install, and publish plugins |

## Words holo uses

These words have one meaning on every page.

- Host: the server that runs Docker and holo.
- Stack: a folder with one folder for each service. Each stack is one
  Docker Compose project. The folder name is the stack name.
- Registered stack: a stack that holo knows. holo keeps the list in its
  configuration file. holo acts only on registered stacks, never on the
  current folder.
- Service: a folder in a stack that holds a `compose.yml`. A service can
  have more than one container, such as an app and its database.
- Service address: how you name a service in a command. Use its name,
  such as `plex`. If two stacks have a service with that name, use
  `<stack>/<name>`, such as `media/plex`.
- Infra stack: the stack named `infra`. It holds the services that serve
  every stack on the host: Dockflare, Caddy and autoheal. See
  [Stacks](stacks.md#the-infra-stack).
- Template: a starting point for a service. `--image` uses the general
  template of holo. `--template dockflare`, `caddy`, and `autoheal` use a
  built-in template for that service.
- Community template: a template from a GitHub repository in your list
  `template_repos`. `--template` uses it by its name. See
  [Community templates](templates.md).
- Question: something that a community template asks you, such as which
  image to use. holo keeps your answers in the managed template file. The
  value of a variable, such as a secret, goes to `holo env` instead.
- Managed template file: a `compose.yml` that `--template` created. Its first
  line starts with `# holo-template:`. `holo update` rewrites it when the
  template changes.
- Local override: the file `compose.local.yml` next to the `compose.yml` of
  a service. It changes the service on this host only. holo never
  rewrites it.
- Preference: a host setting that you set with `holo config`, such as
  `data_dir`. holo gives each preference to Docker Compose as a `HOLO_*`
  variable, such as `HOLO_DATA_DIR`.
- Key setting: a variable that only you have, such as a token. You
  store it with `holo env`. holo gives it to Docker Compose and to plugins.
- App data: the files that a service keeps. They live in
  `<data_dir>/<name>`, where `data_dir` is a preference.
- Route: a way to reach a service from the internet at
  `<name>.<public_domain>`. A tunnel route goes through a Cloudflare
  tunnel. A direct route goes through Caddy on ports 80 and 443 of the host.
- Controller: the container that serves routes: cloudflared for tunnel
  routes, Caddy for direct routes.
- Link network: an `--internal` Docker bridge network named
  `<docker_network>_link_<name>` (default `holo_link_<name>`) that connects
  only the services carrying `holo.networks: "<name>"` across stacks. See
  [Networks](networks.md).
- Disabled: a service or a stack with an empty `.disabled` file in its
  folder. `holo docker up` leaves out a disabled service, and skips a
  disabled stack when you name no stack.
- Backup run: one set of encrypted Restic snapshots that `holo backup create`
  writes under one UTC timestamp: the configuration, the stacks, and the app
  data of one backup.
- Plugin: a separate program named `holo-<name>`. `holo <name>` runs
  it.
