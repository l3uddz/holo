# Stacks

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

- **Base file.** A `compose.yml` in the stack root is optional. When present it
  is loaded first (`-f compose.yml -f compose.auto.yml`), so it can add shared
  settings while the generated network still applies. It must not configure
  `networks.default` beyond its name; holo reports such settings as an error.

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
