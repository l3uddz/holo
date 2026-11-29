# Design

## Context

See proposal.md for the motivation. The current state that shapes the approach:

- `crates/holo-docker/src/ingress.rs` plans `compose.auto.ingress.yml` from the resolved configuration. It knows the intents `public` and `private`, both tunnel routes through Dockflare, and the controller label `holo.ingress.controller: tunnel`.
- `deploy.rs` creates `tunnel_network` on `up` when the plan attaches a service to it, and runs one `docker ps` controller check when the plan wired a tunnel route.
- `scaffold.rs` holds the built-in templates as `Template` values, each with a version and a pinned hash. `dockflare` is the only one.
- caddy-docker-proxy v2.13.1 (`lucaslorentz/caddy-docker-proxy:2.13.1`, read at the tag) turns container labels that start with `caddy` into a Caddyfile:
  - `caddy: <site>` opens a site block, and `caddy.reverse_proxy: "{{upstreams <port>}}"` proxies it to the container's IP addresses on the ingress networks.
  - `CADDY_INGRESS_NETWORKS` names the ingress networks. Only containers on one of them are upstreams. When it is set, Caddy does not inspect its own container to guess them.
  - It reaches Docker through `DOCKER_HOST`, as a moby client `FromEnv`, so a `tcp://` socket proxy works.
  - The image is built `FROM scratch` with `/bin/caddy` as its entrypoint, `EXPOSE 80 443 2019`, `XDG_CONFIG_HOME=/config` and `XDG_DATA_HOME=/data`.

## Goals / Non-Goals

**Goals:**

- A service gets a direct route from two labels, the way it gets a tunnel route today.
- One command creates a Caddy service that serves those routes once `uid`, `gid` and `public_domain` are set.
- The plan reuses the tunnel machinery: the same checks, the same network keys and the same controller check.

**Non-Goals:**

- DNS records (`direct-dns-records`).
- Any Caddy setting besides the site and `reverse_proxy` labels.

## Decisions

### `direct` is a third route kind

`Kind` gains `Direct`. Each kind decides three things: its network (tunnel or direct), the label prefix that means "own labels win" (`dockflare.` or `caddy`), and the labels holo writes. The check order stays the same, with step 4 reading "own route labels of the route's kind". A direct service with only `dockflare.*` labels is not affected by them, and a tunnel service with only `caddy*` labels is not either.

The labels holo writes for `web` with `holo.port: "8080"` and `public_domain` `example.com`:

```yaml
caddy: "web.example.com"
caddy.reverse_proxy: "{{upstreams 8080}}"
holo.ingress.hostname: "web.example.com"
```

`{{upstreams <port>}}` resolves the container's address on the ingress network, so holo needs no target name. This differs from the tunnel route, which uses the service's `hostname` or name. For `network_mode: host`, holo writes `caddy.reverse_proxy: "<lan_ip>:<port>"` instead, because a host-mode container has no address on any Docker network. Without `lan_ip` it warns, as for tunnel routes.

"Own Caddy labels" means a label `caddy`, or one that starts with `caddy.` or `caddy_`. caddy-docker-proxy reads all of them, including `caddy_0` and `caddy_ingress_network`.

### A preference for the direct network

`direct_network` (`HOLO_DIRECT_NETWORK`, default `holo_direct`) lives in `crates/holo-config/src/key.rs` beside `tunnel_network`, with the same validation. The ingress file declares it as an external network under the key `holo_direct`. When `direct_network` equals `docker_network`, the key is `default`, as for the tunnel network. `deploy.rs` creates each network that the plan uses with `docker network create --label holo.managed=true <name>`, in the order docker, tunnel, direct.

A separate network keeps the services that Caddy reaches apart from the tunnel services. Reusing `tunnel_network` would give Caddy a way to every tunnel service.

### One controller check per kind of network

The controller label value `direct` attaches the container to the direct network, as `tunnel` does for the tunnel network. After `compose up -d`, holo runs the `docker ps` check once for each kind that has a wired route: `label=holo.ingress.controller=tunnel` for tunnel routes and `label=holo.ingress.controller=direct` for direct routes. The warning names the label it looked for.

### The `caddy` template

`crates/holo-docker/src/templates/caddy.yml`, version 1, defines two services for the name `<name>`:

- `<name>`: `lucaslorentz/caddy-docker-proxy:2.13.1`.
  - It runs as `${HOLO_UID}:${HOLO_GID}`, with `read_only: true`, `cap_drop: ["ALL"]`, `no-new-privileges`, and the sysctl `net.ipv4.ip_unprivileged_port_start: "0"`. That sysctl lets a user without root bind ports 80 and 443 in the container's own network namespace, so the container needs no capability.
  - It sets `CADDY_INGRESS_NETWORKS: "${HOLO_DIRECT_NETWORK}"` and `DOCKER_HOST: "tcp://<name>-socket-proxy:2375"`.
  - It publishes `80/tcp`, `443/tcp` and `443/udp` (HTTP/3) on all addresses.
  - It bind-mounts `${HOLO_DATA_DIR}/<name>/data` to `/data`, which holds the certificates and the ACME account, and `${HOLO_DATA_DIR}/<name>/config` to `/config`, which holds the saved configuration.
  - It has the label `holo.ingress.controller: "direct"`.
  - It declares only the network `<name>_internal`, so holo adds the direct network and no default network. The direct network is a normal bridge, which is Caddy's way out for ACME.
- `<name>-socket-proxy`: `wollomatic/socket-proxy:1.14.0`, set up like Dockflare's: user `65534:${HOLO_DOCKER_GID}`, read-only, no capabilities, `-allowfrom=<name>`, and the Docker socket mounted read-only. It is only on `<name>_internal`, which is `internal: true`.

The admin API stays at its default, `localhost:2019` inside the container. The port is not published.

### Socket proxy allow-list

With `CADDY_INGRESS_NETWORKS` set and Swarm inactive, caddy-docker-proxy v2.13.1 calls:

| Call | Path | Where |
|---|---|---|
| Ping, with API version negotiation | `HEAD` or `GET /_ping` | `loader.go` |
| Info, for the Swarm check | `GET /v1.x/info` | `generator.go`, `checkSwarmAvailability` |
| Network list, to find the ingress networks by name | `GET /v1.x/networks` | `generator.go`, `getIngressNetworks` |
| Container list | `GET /v1.x/containers/json` | `generator.go` |
| Events | `GET /v1.x/events` | `loader.go` |

The Swarm calls (`services`, `tasks`, `configs`) run only when `info` reports an active Swarm. The container and network inspect calls run only when `CADDY_INGRESS_NETWORKS` is unset. So the allow-list is:

```text
-allowGET=(/v1\.[0-9]+)?/(_ping|version|info|events|containers/json|networks)
-allowHEAD=(/v1\.[0-9]+)?/_ping
```

`version` is allowed because the moby client may ask for it during negotiation. Task 1.1 confirms each path and how socket-proxy anchors the expressions.

### `--direct` on `holo docker new`

`--direct` joins the clap group of `--public` and `--private`, needs `--port`, and writes `holo.ingress: "direct"`. It conflicts with `--template`, as the other two do.

### Next steps after a `caddy` template

The `info` lines say to: open ports 80 and 443 to this host; make `${HOLO_DATA_DIR}/<name>` writable by `uid:gid`; create a DNS-only record for each direct hostname that points at this host's public address; and run `holo docker up`. The DNS step goes away in `direct-dns-records`.

## Risks / Trade-offs

- **Ports 80 and 443 are taken.** If another program uses them, `compose up` fails for the Caddy service. That is Docker's normal error, and holo adds nothing.
- **Certificates need DNS first.** Caddy asks Let's Encrypt for a certificate when it sees the site. Until the record points at the host, the HTTP-01 challenge fails and Caddy retries with backoff. The next-steps lines say to create the record first.
- **A writable root is not needed.** Caddy writes only under `XDG_DATA_HOME` and `XDG_CONFIG_HOME`. Task 1.2 confirms this before the template uses `read_only: true`.
- **Labels with `{{` reach Compose.** Compose does not interpret `{{`. holo still writes `$` as `$$`, as it does for every value.

## Secrets

This change handles no secret. The template stores none, and holo writes only hostnames, ports and network names.
