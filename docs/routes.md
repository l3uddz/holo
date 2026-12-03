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

The service joins `tunnel_network`, which is `holo_tunnel` by default, and
keeps its default network. `up` creates `tunnel_network` if it is missing.
If `tunnel_network` is the same as `docker_network`, holo uses the default
network of the stack instead.

A service on `network_mode: host` gets the route `http://<lan_ip>:<port>`
and no network.

A service that sets its own `dockflare.*` labels, for example for path
rules, keeps them. holo only adds the tunnel network.

## Direct routes: `direct`

Some traffic must not pass through the Cloudflare proxy or tunnel, such as
media streaming. A direct route serves a service on ports 80 and 443 of the
host through [Caddy](https://caddyserver.com) and
[caddy-docker-proxy](https://github.com/lucaslorentz/caddy-docker-proxy),
with a TLS certificate from Let's Encrypt. To set up Caddy, see
[Caddy](caddy.md).

```yaml
services:
  media:
    labels:
      holo.ingress: direct
      holo.port: "32400"
```

For such a service, holo writes these labels into
`.compose.auto.ingress.yml`:

```yaml
holo.caddy: "media.example.com"
holo.caddy.reverse_proxy: "{{upstreams 32400}}"
holo.ingress.hostname: "media.example.com"
```

The service joins `direct_network`, which is `holo_direct` by default. `up`
creates it if it is missing. The rules of tunnel routes apply too:

- The service keeps its default network.
- If `direct_network` is the same as `docker_network`, holo uses the default
  network of the stack.
- An invalid port or name produces a warning only.

A service on `network_mode: host` gets
`holo.caddy.reverse_proxy: "<lan_ip>:<port>"` and no network. Use an IPv4
`lan_ip`. `holo_direct` is an IPv4 network, so Caddy cannot reach an IPv6
address.

A direct service that sets its own `holo.caddy` labels keeps them, and holo
only adds the network. That covers `holo.caddy`, `holo.caddy.<directive>`,
and the numbered forms, such as `holo.caddy_0` and
`holo.caddy_1.<directive>`. Labels that start with plain `caddy` are for
another Caddy, and change nothing. holo warns about `caddy_ingress_network`
on a direct service. That label makes Caddy look for the service on another
network, so the route can find nothing.

Before you use direct routes, read
[What a direct route exposes](caddy.md#what-a-direct-route-exposes).

## Controllers

A controller is the container that serves routes. holo attaches a
controller to its network and gives it no route of its own.

### Tunnel controllers

cloudflared serves the tunnel routes. It carries the label
`holo.ingress.controller: tunnel`. holo attaches it to `tunnel_network` the
same way as a service with a route. `up` creates the tunnel network even in
a stack whose only tunnel user is cloudflared. The
[Dockflare template](dockflare.md) sets this label for you.

After a `holo docker up` that wired at least one route, holo looks for a
running container with that label anywhere on the host. If it finds none, it
warns. The warning never fails the command, and the routes stay wired. The
order in which stacks deploy does not matter.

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

The label also makes holo attach that container to `tunnel_network`, next to
the networks that it already has.

### Direct controllers

Caddy carries the label `holo.ingress.controller: direct`. holo attaches it
to `direct_network` without a route. After a `holo docker up` that wired a
direct route, holo warns if no running container has that label, as it does
for tunnel controllers.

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

holo never fails a command because of a route. If `public_domain` is unset,
holo logs one note per stack and skips the routes that need it.

holo skips the route and logs a warning in each case below.

- `holo.ingress` or `holo.port` is not valid.
- The service name is not a valid hostname, or another registered stack
  uses it.
- The service uses a `network_mode` other than `host`.
- A service on `network_mode: host` has no `lan_ip`.

If `up` warns that it found no running container with the label
`holo.ingress.controller`, start the controller. For a tunnel route, see
[Dockflare](dockflare.md). For a direct route, see [Caddy](caddy.md).
