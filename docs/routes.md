# Routes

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

#### Direct controllers

Caddy carries the label `holo.ingress.controller: direct`, so holo attaches
it to `direct_network` without a route. After a `holo docker up` that wired a
direct route, holo warns if no running container has that label, as it does
for [tunnel controllers](#tunnel-controllers).
