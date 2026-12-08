# Stacks

This page helps you create, register, and park stacks, and use the infra
stack. It also explains how to share a host and adopt a stack that you
already have. For other terms, see [Words holo uses](README.md#words-holo-uses).

A stack is a folder with one folder for each service. Each stack is its own
Docker Compose project, and the folder name is the project name. holo acts
only on registered stacks, which holo lists in its configuration file. It
never acts on the current folder, so every command works the same from any
folder.

## What a stack holds

```text
media/
├── .holo-stack              # marks the stack, also while it has no service
├── compose.yml              # optional: extra shared settings
├── .env                     # optional: stack variables
├── plex/compose.yml
└── plex/compose.local.yml   # optional: changes for this host
```

- A folder is a service only when it holds a `compose.yml`. holo skips
  hidden folders and `lost+found`.
- The empty file `.holo-stack` is the marker of a stack. It tells an empty
  stack apart from an empty mount point. `holo stack new`, `holo stack add`,
  and `holo docker up` write it, and nothing removes it.
- A `compose.yml` in the stack folder is the base file. It is optional. If
  it is there, holo loads it first (`-f compose.yml -f .compose.auto.yml`).
  It can add shared configuration, and the network that holo generates still
  applies. It must not set any field in `networks.default` other than its
  name. holo reports other fields as an error.
- `compose.local.yml` changes a service on this host only. See
  [Local overrides](services.md#local-overrides).

## Manage stacks: `holo stack`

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

### Make a stack

`holo stack new <name>` creates the folder `<name>` in `stacks_dir`, which
is `~/holo` by default. The folder holds only the marker `.holo-stack`. The
name uses lowercase letters, digits, `-`, and `_`, because it is also the
Compose project name. Until the stack has a service, `holo docker up` skips
it with a note.

### Register a folder that exists

`holo stack add` registers a folder that has a service, a base
`compose.yml`, or the marker. It writes the marker. Give it a name in
`stacks_dir`, or an absolute path. holo refuses relative paths and `/`.
With `--name`, holo registers the stack under that name. If you omit
`--name`, holo uses the folder name. If the name is already registered,
holo reports the taken name before it checks for a Compose project name
clash.
holo refuses a second registration of the same folder, even through a link.

`holo stack add` refuses a folder inside a registered stack or a folder
that contains one. holo follows links when it checks the paths. If
`stacks_dir` is a registered stack folder or lies inside one, set it to a
folder outside that stack before you run `holo stack new`.

### List and unregister stacks

`holo stack ls` shows each stack as `enabled` or `disabled`, with its name
and path. If the folder of a stack no longer exists, the line ends with
`(missing)`. `holo stack rm <name>` unregisters a stack and leaves its files
alone. The next `holo docker up infra` detaches cloudflared and Caddy from the
stack's ingress networks. Once no container uses the stack's networks, the
next `holo docker up` or `down` removes them.

```text
enabled   infra  /home/alice/holo/infra
disabled  media  /home/alice/holo/media
enabled   old    /srv/old (missing)
```

holo stores the registered stacks in the `[stacks]` table of the
configuration file.

### Park a stack: `holo stack disable`

`holo stack disable <name>` parks (temporarily disables) a stack. It writes
a `.disabled` file in the stack folder and changes nothing else. The
containers of the stack keep running until you run `holo docker down <name>`.
holo says so when it disables the stack.

- Without stack names, `holo docker up` and `config` skip a disabled stack
  with a note that names `holo stack enable <name>`. `down` still stops it.
- `holo docker up <name>` refuses a disabled stack.
- `holo docker config <name>` and `holo docker ls` note that the stack is
  disabled, and run. `holo docker ls` shows every service of a disabled
  stack as `disabled`, because `up` starts none of them.
- Each service keeps its own enabled state. When you enable the stack
  again, each service returns to that state. `holo docker enable` and
  `disable` still change a service of a disabled stack, and tell you to
  run `holo stack enable <name>` first.

`holo stack enable <name>` brings the stack back, and tells you to run
`holo docker up <name>`. If the stack is already in the state that you ask
for, holo notes it and changes nothing.

If you disable `infra`, holo warns. While `infra` is disabled,
`holo docker up` does not start or update the tunnel, the proxy, or
autoheal. `holo stack disable --help` says this too.

## Several stacks

Without a stack name, `holo docker up`, `down`, `config`, and `ls` run for
every registered stack, one after another. They stop at the first failure.
They run `infra` first (last for `down`), then the other stacks in name
order. With several stacks, `ls` shows each service as `<stack>/<name>`.

Stacks share `data_dir`, while each stack gets its own Docker networks
(`holo_<stack>`, `holo_tunnel_<stack>`, `holo_direct_<stack>`). To connect
specific services across stacks, see [Networks](networks.md). A service name
must still be unique across all registered stacks, for addresses, routes, and
link networks. `holo docker new` refuses a name that another registered stack
uses. `holo docker up` and `config` warn about duplicate names in existing
stacks.

## Shared hosts

Every user on one Docker host shares the same Compose project names. If two
users each have a stack folder named `media`, both stacks use the `media`
project. Running `holo docker up` or `down` on one stack can then stop or
remove the containers of the other.

Before `holo docker up` and `holo docker down` change
Docker, holo lists the containers of the stack Compose project. Each
container has a label with the folder that it comes from. holo refuses the
stack if a label names an unreadable folder or a folder outside the stack.
It also refuses a label that names a folder inside another registered stack,
including a stack within the one you deploy. The error names the project and
the folder. holo changes nothing in Docker for the stack. The generated `.compose.auto*.yml`
files in the stack folder stay as they were. A container with no folder label,
or with a folder that no longer exists, does not count. A stack that you
moved still deploys.

To fix the clash, do one of these:

- Give your stack another folder name. Run `holo stack rm <name>`. Move the
  folder. Then run `holo stack add <new path>`.
- Set `name:` in the `compose.yml` of the stack folder. Compose then uses
  that project name.
- If the other folder is an old copy of your stack, run
  `docker compose -p <project> down` first.

The error suggests the fix that fits:

- If `name:` in the `compose.yml` of the stack folder or the variable
  `COMPOSE_PROJECT_NAME` gave the project its name, a new folder name does
  not help. The error tells you to change that name instead.
- If the other folder is one of your own registered stacks, the error names
  that stack and does not suggest `docker compose down`, because that stack
  is in use.

A host has one infra stack, so only one user keeps it. Another name does
not help for `infra`, because its containers and networks use fixed names.
Unregister your copy with `holo stack rm infra`, or stop an old copy with
`docker compose -p infra down`.

## The infra stack

The stack named `infra` holds the services for the whole host. These come
from the `dockflare`, `caddy`, and `autoheal` templates, together with their
helper containers (such as the socket proxies, Redis, and cloudflared). Each
runs once on the host and serves every stack.

- `holo docker new <name> --template <template>` puts the service in
  `infra`. If `infra` is not registered, holo creates `<stacks_dir>/infra`
  and registers it, as `holo stack new infra` does. holo refuses an address
  that names another stack.
- A host has one service of each of these templates. holo refuses a second
  one, even when the first one is disabled.
- `holo docker up` runs `infra` first, so the tunnel and the proxy run
  before the apps that use them. `holo docker down` stops it last.
- `holo docker up` refuses a stack other than `infra` that holds an
  enabled service from one of these templates. It says how to move it. `holo docker config` warns, and `holo docker down`
  works as before.

Put your apps in other stacks. `holo docker new <name> --image <image>`
never picks `infra` by itself. Name it, as in `infra/<name>`, only when you
mean it.

## Adopt a stack that you already have

A stack that already uses this layout needs no changes, other than
preferences that match it. For example, if you want stack networks named
`edge_<stack>` instead of `holo_<stack>`, run
`holo config set docker_network edge`.

- The Compose project name still comes from the stack folder.
- The variables in `.env` keep working, because holo only adds `HOLO_*`
  variables and key settings from `holo env`.
- With the default `data_dir` of `/opt`, holo prepares the bind mounts
  (host folders shared with containers) under `/opt` as before.

To use backup and restore, keep each app data folder separate from all
registered stack folders.

Register the stack with `holo stack add`. Then run `holo docker config` to
see the result before `holo docker up`.

holo needs Docker Compose v2.20.3 or later, the first version that Docker
documents for `include`. Every such version supports `!reset` in a local
override. `!override` needs v2.24.4 or later.

If the stack still has `core/` or `app/` folders from an older holo, see
[Upgrade notes](upgrade-notes.md#move-to-the-flat-layout-and-the-infra-stack).

## If something goes wrong

- If `holo docker up <name>` says that the stack is disabled, run
  `holo stack enable <name>` first.
- If `holo stack enable` or `disable` says that a stack `is not a stack`,
  its folder has no service, no `compose.yml` and no `.holo-stack`. If the
  stack is on another filesystem, mount it. Otherwise run
  `holo stack rm <name>`.
- If holo refuses a stack with a `core` or `app` folder, the stack uses the
  layout of an older holo. See
  [Upgrade notes](upgrade-notes.md#move-to-the-flat-layout-and-the-infra-stack).
- If `holo docker up` refuses a stack because it holds a service from the
  `dockflare`, `caddy`, or `autoheal` template, move that service to `infra`.
  The error says how.
- If `holo docker up` or `down` says that containers of another
  folder also use the Compose project, another folder uses the same
  project name. See [Shared hosts](#shared-hosts).
- If `holo docker up` skips a new stack with a note, the stack has no
  service yet. Add one with `holo docker new <stack>/<name> --image <image>`.
