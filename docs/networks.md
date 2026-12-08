# Networks

This page explains how holo isolates each [stack](README.md#words-holo-uses) on
its own Docker networks, how routed services keep outbound internet access, and
how to connect two services in different stacks with `holo.networks`.

## How stacks stay isolated

Every registered stack gets its own Docker bridge network, named
`<docker_network>_<stack>` (by default `holo_<stack>`). Services in the same
stack that declare no `networks:` join that network automatically and reach each
other by service name or `<service>.internal`. Services in other stacks cannot
reach them.

Suppose a host has two stacks:

- `apps` (with `web` and `postgres`) gets `holo_apps`.
- `media` (with `plex`, routed with `holo.ingress: direct`) gets `holo_media`
  and `holo_direct_media`.

What can talk to what:

- `web` reaches `postgres:5432` over `holo_apps`.
- `plex` reaches the internet (for example, for metadata lookups) over
  `holo_media`, because every stack default network has normal outbound
  internet access.
- `caddy` reaches `plex` over `holo_direct_media`.
- `plex` cannot reach `web` or `postgres`, even if both `apps` and `media` have
  routes through Caddy or Dockflare, because `apps` and `media` use separate
  ingress networks (`holo_direct_apps` vs `holo_direct_media`, and
  `holo_tunnel_apps` vs `holo_tunnel_media`).

## Which option should I use?

| Goal | What to do |
| --- | --- |
| Two services belong together (an app and its database or cache) | Put both in the same stack and omit `networks:`. They share `holo_<stack>`. |
| Keep groups of apps separate from each other | Put them in separate stacks (`holo stack new <name>`). Each stack gets its own `holo_<stack>` and ingress networks. |
| Let two specific services in different stacks talk | Add the same `holo.networks` label to both services. holo connects only those two services over an `--internal` link network. |
| Reach a service from the internet or your LAN | Add `holo.ingress` (`public`, `private`, or `direct`) and `holo.port`. See [Routes](routes.md). |
| Hide a helper container from the rest of its own stack | Put the helper on a service-local `internal: true` network inside that service's `compose.yml`. |

## Connect two services across stacks

Use a **link network** when two specific services in different stacks must talk
without merging those stacks.

Suppose `apps/postgres` needs to serve `tools/analytics`, while other services
in `apps` and `tools` stay isolated.

### Option A: set `holo.networks` in `compose.yml`

Add the same link name to both services' `compose.yml`:

```yaml
# apps/postgres/compose.yml
services:
  postgres:
    labels:
      holo.networks: "postgres"
```

```yaml
# tools/analytics/compose.yml
services:
  analytics:
    labels:
      holo.networks: "postgres"
```

### Option B: set `holo.networks` on one host with `holo docker override`

To add the link in `compose.local.yml` without editing `compose.yml`:

```sh
holo docker override postgres --label holo.networks=postgres
holo docker override analytics --label holo.networks=postgres
```

### Check and deploy both stacks

Validate and deploy both stacks:

```sh
holo docker config apps tools
holo docker up apps tools
```

During `holo docker up`, holo creates the `--internal` network
`holo_link_postgres` once, writes `.compose.auto.networks.yml` in each stack,
and attaches only `postgres` and `analytics` to `holo_link_postgres`:

```text
✓ generated .compose.auto.yml for network holo_apps with 2 service(s)
→ creating docker network holo_link_postgres
→ pulling images
→ starting containers
✓ stack is up
```

`analytics` now reaches `postgres:5432` (or `postgres.internal:5432`), while
other services in `apps` and `tools` still cannot reach each other. Both
`postgres` and `analytics` keep their stack default networks (`holo_apps` and
`holo_tools`) as well.

Use one narrow link name per relationship (such as `postgres` or `redis`)
instead of one shared link for every service.

## Join more than one link network

Separate multiple link names with commas:

```yaml
services:
  analytics:
    labels:
      holo.networks: "postgres,redis"
```

holo trims spaces around commas, removes duplicates, and attaches `analytics`
to both `holo_link_postgres` and `holo_link_redis`.

Link names must be 1 to 63 lowercase ASCII letters, digits, `_`, and `-`,
starting with a letter or digit.

## Turn a link off on one host

If `compose.yml` sets `holo.networks` and you want to disable it on one host,
set `holo.networks` to `none` in `compose.local.yml`:

```sh
holo docker override analytics --label holo.networks=none
holo docker up tools
```

When no service in a stack uses a link network anymore, holo removes
`.compose.auto.networks.yml` and logs:

```text
· removed .compose.auto.networks.yml: no service uses link networks
```

The link network itself stays while any container uses it, so another stack
can still share it. Once no container uses it, the next `holo docker up` or
`holo docker down` removes it:

```text
→ removing unused docker network holo_link_postgres
```

See [Unused networks](#unused-networks).

## Details

### Network names and labels

holo derives every network name from the three network prefix preferences
(`docker_network`, `tunnel_network`, and `direct_network`; see
[Configuration](configuration.md)) and stamps `holo.managed=true` on each
network it creates:

| Network | Docker name (default prefixes) | `--internal` | Docker labels |
| --- | --- | --- | --- |
| Stack default | `holo_<stack>` | No | `holo.managed=true`, `holo.stack=<stack>`, `com.docker.compose.project=<project>` |
| Stack tunnel | `holo_tunnel_<stack>` | Yes | `holo.managed=true`, `holo.ingress.network=tunnel`, `holo.stack=<stack>`, `com.docker.compose.project=<project>` |
| Stack direct | `holo_direct_<stack>` | Yes | `holo.managed=true`, `holo.ingress.network=direct`, `holo.stack=<stack>`, `com.docker.compose.project=<project>` |
| Cross-stack link | `holo_link_<name>` | Yes | `holo.managed=true`, `holo.link=<name>` |

A network has no `com.docker.compose.project` label if it existed before holo
added that label, or if holo created it while it skipped host checks. See
[How controllers attach to per-stack ingress networks](#how-controllers-attach-to-per-stack-ingress-networks).

The three prefix preferences (`docker_network`, `tunnel_network`, and
`direct_network`) must be pairwise distinct.

### Why ingress and link networks are `--internal`

Docker's `--internal` flag removes the default outbound route from a bridge
network. Containers on an `--internal` network still talk to every other
container on that same network, so Caddy and cloudflared reach your routed
services, and linked services reach each other.

Making ingress and link networks `--internal` solves two problems:

1. **Outbound internet stays on the stack default network.** Docker picks a
   container's default gateway alphabetically among its non-internal networks.
   Because `holo_direct_<stack>`, `holo_tunnel_<stack>`, and
   `holo_link_<name>` are `--internal`, they never override `holo_<stack>`, so
   services like `plex` keep outbound internet access through `holo_<stack>`.
2. **Air-gapped services stay air-gapped.** A service that declares only its own
   `internal: true` network never gains internet access just because you attach
   it to a link or ingress network.

### How controllers attach to per-stack ingress networks

When you deploy an app stack (for example `holo docker up media`) that uses a
tunnel or direct route:

1. holo creates `holo_tunnel_media` or `holo_direct_media` if missing.
2. Before `docker compose up -d`, holo finds every container labelled
   `holo.ingress.controller=tunnel` or `direct` (including stopped or
   restarting containers, skipping `host`, `none`, and `container:` network
   modes) and runs `docker network connect` to attach it live. `cloudflared`
   and `caddy` do not restart.
3. For every non-host-mode direct service, holo stamps
   `caddy_ingress_network: "<direct_network>_<stack>"` in
   `.compose.auto.ingress.yml`, so Caddy knows which network holds that
   container's upstream IP.

When you deploy `infra` (`holo docker up infra`), holo finds the tunnel and
direct networks of every registered stack and attaches cloudflared and Caddy
(controllers without `network_mode`) to them the same way: before `docker compose up -d`, and again after it in
case Compose recreated them. holo never writes these networks into the
generated files of `infra`, so a new routed stack never changes the
controllers' Compose configuration and never makes Compose recreate them.

The stack networks that holo creates also carry Docker Compose's
`com.docker.compose.project` label, so tools that group networks by Compose
project show them under their stack. `<project>` is the project name that
Compose resolves for the stack: the stack's folder name, unless the stack
sets `name:` or `COMPOSE_PROJECT_NAME`. Link networks span two stacks and
carry no project label. Docker can't change the labels of a network, so a
network created before holo added this label keeps none, until you remove
it and deploy again. When holo skips host checks, it has no project name and
creates the network without the label.

When you remove a stack with `holo stack rm`, the controllers stay on its
ingress networks until you deploy `infra` again. That `up` detaches them with
`docker network disconnect`, without recreating them. holo detaches
controllers only from managed tunnel and direct networks whose `holo.stack`
label names a stack that is no longer registered. Once no container uses
the removed stack's default and ingress networks, holo removes them at the end
of that `up` or of a later `up` or `down`, unless a registered stack uses the
same name for one of its own networks.

### Unused networks

holo marks the networks it creates `external` in the generated files, so
Compose never removes them. holo removes them itself at the end of every
`holo docker up` that deploys at least one stack and every `holo docker down`
that acts on at least one, when no stack failed. An `up` in which every
selected stack is disabled or has no services removes nothing. It removes:

- a link network, labelled `holo.link`;
- the default and ingress networks of a stack that is no longer registered,
  labelled `holo.stack`. A disabled stack is still registered.

holo removes such a network only when no container uses it. A stopped
container still uses its networks, so its next start works. holo also checks
that the network's name is the one the current `docker_network`,
`tunnel_network` and `direct_network` preferences give it. If holo cannot
list or remove a network, it warns, and the command still succeeds.

holo keeps a registered stack's own default and ingress networks, also after
`holo docker down`, because the stack usually comes back up. It also keeps a
network whose name a registered stack uses for its own networks, whatever its
labels.

### Generated file

holo writes link network wiring to `.compose.auto.networks.yml` in the stack
folder, and loads it before `.compose.auto.ingress.yml`. Keep it out of version
control (ignore `.compose.auto*.yml` in `.gitignore`). holo refreshes it on
`holo docker config` and `holo docker up`, and removes it on `holo docker down`.

## If something goes wrong

### `all predefined address pools have been fully subnetted`

Docker's default bridge address pool provides about 31 bridge networks. On a
host with `bridge` (1), built-in template networks (up to 5 for Dockflare,
Caddy, and autoheal), and any unused old networks, you can run roughly 6 to 8
routed stacks before Docker runs out of subnets.

1. Remove old or unused networks first. holo removes its own unused networks
   (see [Unused networks](#unused-networks)), but not the networks that other
   tools made, or that holo made under a `docker_network`, `tunnel_network` or
   `direct_network` value that you have since changed:

   ```sh
   docker network ls
   docker network rm <unused-network>
   ```

2. If you run more stacks than the default pool fits, expand Docker's address
   pool in `/etc/docker/daemon.json` with `/24` subnets:

   ```json
   {
     "default-address-pools": [
       { "base": "172.17.0.0/12", "size": 24 },
       { "base": "192.168.0.0/16", "size": 24 }
     ]
   }
   ```

   Then restart Docker (`sudo systemctl restart docker`). Existing networks
   keep their subnets; new networks use `/24` blocks (hundreds of networks).

### `docker_network, tunnel_network and direct_network must be distinct`

All three network prefix preferences must have different values. Check them
with `holo config list` and change any duplicate with `holo config set`.

### Network name collision error

holo refuses to deploy when a stack name or link name produces the same Docker
network name as another registered stack, the `holo_link_*` namespace, a bare
ingress prefix, or a managed template network (for example, having both stacks
`apps` and `tunnel_apps`, which both produce `holo_tunnel_apps`). Rename one of
the stacks or change the network prefix preferences.

### `holo.networks entries must be ...`

One of the comma-separated names in `holo.networks` has uppercase letters,
spaces, punctuation other than `_` or `-`, or is empty (such as `a,,b`). Fix the
label in `compose.yml` or `compose.local.yml` and run
`holo docker config <stack>`.

### `holo cannot attach link networks to a service with network_mode`

Docker does not attach bridge networks to a container that uses `network_mode`
(such as `host` or `service:<other>`). Remove `holo.networks` from that service
(or override it with `holo.networks=none`).

### `caddy_ingress_network names another network than this stack's direct network`

The service sets `caddy_ingress_network` to a network other than
`<direct_network>_<stack>`. holo does not overwrite your label, so Caddy may
fail to find the upstream. Remove `caddy_ingress_network` from `compose.yml` or
`compose.local.yml` so holo can stamp this stack's direct network.

### `Caddy template version 6 is outdated`

Caddy needs template version 7, which adds `holo_<name>_egress` so Caddy can
still reach Let's Encrypt now that per-stack direct networks are `--internal`.
Move any local edits from `caddy/compose.yml` into `caddy/compose.local.yml`,
run `holo update --force`, and then `holo docker up infra`.
