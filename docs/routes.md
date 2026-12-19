# Routes

This page helps you make a service reachable from the internet at
`<name>.<public_domain>`, such as `whoami.example.com`, and turn a route off.
For other terms, see [Words holo uses](README.md#words-holo-uses).

A route is optional. A stack can give a route to any, all, or none of its
services. A host without a tunnel or Caddy deploys its services without
routes.

## The three kinds of route

| `holo.ingress` | Route | Who serves it |
| --- | --- | --- |
| `public` | Through the Cloudflare tunnel, open to everyone | cloudflared, set up by [Dockflare](dockflare.md) |
| `private` | Through the Cloudflare tunnel, behind a Cloudflare Access login | cloudflared, set up by [Dockflare](dockflare.md) |
| `direct` | On ports 80 and 443 of the host, outside the Cloudflare proxy and tunnel | [Caddy](caddy.md) |
| `none` | No route | |

Every route needs `public_domain`. Set it with
`holo config set public_domain example.com`.

## Ask for a route

A service asks for a route with two labels in its own Compose file:

```yaml
services:
  whoami:
    labels:
      holo.ingress: public   # public, private, direct or none
      holo.port: "80"        # the container port
```

`holo docker new` writes these labels for you when you add `--public`,
`--private`, or `--direct` with a port:

```sh
holo docker new whoami --image traefik/whoami:v1.10 --public 80
```

Then run `holo docker up <stack>`. holo reads the resolved configuration on
`holo docker up` and `holo docker config`, and writes the route labels into
`.compose.auto.ingress.yml`.
When no service has a route any more, holo removes that file and shows
`· removed .compose.auto.ingress.yml: no service has a route`.

## Tunnel routes: `public` and `private`

For a `public` or `private` service, holo writes these labels:

- `dockflare.hostname` is `<service>.<public_domain>`, such as
  `whoami.example.com`.
- `dockflare.service` is `http://<hostname>:<port>`. The hostname is the
  `hostname` set on the service, such as `whoami.internal`, or else its
  service name.
- `dockflare.access.groups` is `dockflare_public_group` for `public`, and
  `dockflare_private_group` for `private`. The defaults are the built-in
  groups of Dockflare, `public-default-bypass` and `authenticated-default`.
  Any group must exist in Dockflare. If it does not exist, the route has no
  Access protection. See [Access groups](dockflare.md#access-groups).
- `holo.ingress.hostname` records the route on the container.
  `docker ps --filter label=holo.ingress.hostname` lists the containers that
  have a route.

The service joins this stack's `--internal` tunnel network,
`<tunnel_network>_<stack>` (such as `holo_tunnel_apps`), and keeps its stack
default network (`holo_apps`) for outbound internet access. `up` creates the
network if it is missing and attaches `cloudflared` to it live. See
[Networks](networks.md).

A service on `network_mode: host` gets the route `http://<lan_ip>:<port>`
and no network.

A service that sets its own `dockflare.*` labels, for example for path
rules, keeps them. holo only adds the tunnel network.

## Direct routes: `direct`

Some traffic must not pass through the Cloudflare proxy or tunnel, such as
media streaming. A direct route serves a service on ports 80 and 443 of the
host through [Caddy](https://caddyserver.com) and
[caddy-docker-proxy](https://github.com/lucaslorentz/caddy-docker-proxy),
with a TLS certificate from Let's Encrypt. Caddy defaults to HTTP/2 over TCP
so WAN media streams use kernel TCP BBR instead of QUIC; see
[HTTP/3 and media streaming](caddy.md#http3-and-media-streaming). To set up
Caddy, see [Caddy](caddy.md).

```yaml
services:
  media:
    labels:
      holo.ingress: direct
      holo.port: "32400"
```

For such a service in stack `media`, holo writes these labels into
`.compose.auto.ingress.yml`:

```yaml
holo.caddy: "media.example.com"
holo.caddy.reverse_proxy: "{{upstreams 32400}}"
caddy_ingress_network: "holo_direct_media"
holo.ingress.hostname: "media.example.com"
```

The service joins this stack's `--internal` direct network,
`<direct_network>_<stack>` (such as `holo_direct_media`). `up` creates it if
it is missing and attaches Caddy to it live. The rules of tunnel routes apply
too:

- The service keeps its stack default network (`holo_media`) for outbound
  internet access.
- `docker_network`, `tunnel_network`, and `direct_network` must be distinct.
- An invalid port or name produces a warning only.

A service on `network_mode: host` gets
`holo.caddy.reverse_proxy: "<lan_ip>:<port>"` and no network or
`caddy_ingress_network` label. Use an IPv4 `lan_ip`. `holo_caddy_egress` and
per-stack direct networks are IPv4 networks, so Caddy cannot reach an IPv6
address.

A direct service that sets its own `holo.caddy` labels keeps them, and holo
adds the stack's direct network and `caddy_ingress_network` (unless the
service already sets it). That covers `holo.caddy`, `holo.caddy.<directive>`,
and the numbered forms, such as `holo.caddy_0` and
`holo.caddy_1.<directive>`. Labels that start with plain `caddy` are for
another Caddy, and change nothing. If a service sets `caddy_ingress_network`
to another network than this stack's direct network, holo warns and leaves
your label alone.

Before you use direct routes, read
[What a direct route exposes](caddy.md#what-a-direct-route-exposes).

## Controllers

A controller is the container that serves routes. holo attaches a
controller to each routed stack's ingress network and gives it no route of
its own.

### Tunnel controllers

cloudflared serves the tunnel routes. It carries the label
`holo.ingress.controller: tunnel`. When you deploy a routed stack, `holo
docker up` creates that stack's `--internal` tunnel network and runs
`docker network connect` to attach cloudflared live without restarting it.
When you deploy `infra`, holo attaches cloudflared to every routed stack's
tunnel network the same way, also after Compose recreates it, unless
cloudflared sets `network_mode`. It also detaches cloudflared from the tunnel
network of a stack that you removed with `holo stack rm`. A new routed
stack never makes holo recreate cloudflared. The
[Dockflare template](dockflare.md) sets this label for you.

After a `holo docker up` that wired at least one route, holo looks for a
running container with that label anywhere on the host. If it finds none, it
warns. The warning never fails the command, and the routes stay wired. The
order in which stacks deploy does not matter.

If `docker network connect` fails, holo warns `could not attach tunnel
controller <name> to <network>` and continues. The controller then runs but
can't reach that stack. Fix the cause in the warning, then run
`holo docker up <stack>` again.

The check sees only whether such a container runs. It cannot tell that
Dockflare is down, that cloudflared has a wrong token or tunnel ID, or that
the tunnel is not healthy in Cloudflare.

To adopt a cloudflared that you set up by hand, add the label to its
service, for example in `compose.local.yml`. Then deploy it again. Until it
has the label, every `up` with a route warns.

```yaml
services:
  cloudflared:
    labels:
      holo.ingress.controller: tunnel
```

The label also makes holo attach that container to each routed stack's tunnel
network, next to the networks that it already has.

### Direct controllers

Caddy carries the label `holo.ingress.controller: direct`. holo attaches it
to each routed stack's `--internal` direct network without a route, with
`docker network connect`, when a routed stack or `infra` deploys, unless
Caddy sets `network_mode`. After a `holo docker up` that wired a direct
route, holo warns if no running container has that label, and if an attach
fails, as it does for tunnel controllers.

## Turn a route off on one host

Set `holo.ingress: none` in `compose.local.yml` for the service. Then deploy
the stack:

```sh
holo docker override whoami --label holo.ingress=none
holo docker up <stack>
```

This does not turn off the route of the Dockflare UI, which comes from the
Dockflare service's own labels. See
[Turn the UI route off](dockflare.md#turn-the-ui-route-off).

## If something goes wrong

If a route needs a network key that your stack already declares,
`holo docker config` and `holo docker up` stop and name the key. Rename it
in the stack's `networks` section and in the services that use it. This
applies to `holo_tunnel` for tunnel routes and `holo_direct` for direct
routes only when holo would add that network. Check services in inactive
Compose profiles too.

If `public_domain` is unset, holo logs one note per stack and skips the
routes that need it.

holo skips the route and logs a warning in each case below.

- `holo.ingress` or `holo.port` is not valid.
- The service name is not a valid hostname, or another registered stack
  uses it.
- The service uses a `network_mode` other than `host`.
- A service on `network_mode: host` has no `lan_ip`.

If `up` warns that a service sets `dockflare.enable` without `holo.ingress`,
holo joins it to no tunnel network, so cloudflared can't reach it by name.
Add `holo.ingress: public` or `private` to the service and keep its own
`dockflare.*` labels.

If `up` warns that it found no running container with the label
`holo.ingress.controller`, start the controller. For a tunnel route, see
[Dockflare](dockflare.md). For a direct route, see [Caddy](caddy.md).
