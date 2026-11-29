# Design

## Context

See proposal.md for the motivation. The current state that shapes the approach:

- `crates/holo-docker/src/ingress.rs` plans `compose.auto.ingress.yml` from the resolved configuration. It knows the intents `public` and `private`, both tunnel routes through Dockflare, and the controller label `holo.ingress.controller: tunnel`.
- `deploy.rs` creates `tunnel_network` on `up` when the plan attaches a service to it, and runs one `docker ps` controller check when the plan wired a tunnel route.
- `scaffold.rs` holds the built-in templates as `Template` values, each with a version and a pinned hash. `dockflare` is the only one.
- caddy-docker-proxy v2.13.1 (`lucaslorentz/caddy-docker-proxy:2.13.1`, read at the tag) turns container labels into a Caddyfile:
  - It reads the labels of **every** container on the daemon whose key matches `^<prefix>(_\d+)?(\.|$)`, with the prefix quoted by `regexp.QuoteMeta`. The prefix is `caddy` unless `CADDY_DOCKER_LABEL_PREFIX` sets another one. Networks do not limit which containers add sites.
  - `<prefix>: <site>` opens a site block, and `<prefix>.reverse_proxy: "{{upstreams <port>}}"` proxies it to the container's IPv4 addresses on the ingress networks.
  - `CADDY_INGRESS_NETWORKS` names the ingress networks. They only filter the addresses that `upstreams` returns. When it is set, Caddy does not inspect its own container to guess them. A container's own `caddy_ingress_network` label overrides the choice for that container.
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

`Kind` gains `Direct`. Each kind decides three things: its network (tunnel or direct), the labels that mean "own labels win", and the labels holo writes. The check order stays the same, with step 4 reading "own route labels of the route's kind". A direct service with only `dockflare.*` labels is not affected by them, and a tunnel service with only `caddy*` labels is not either.

The labels holo writes for `web` with `holo.port: "8080"` and `public_domain` `example.com`:

```yaml
holo.caddy: "web.example.com"
holo.caddy.reverse_proxy: "{{upstreams 8080}}"
holo.ingress.hostname: "web.example.com"
```

`{{upstreams <port>}}` resolves the container's address on the ingress network, so holo needs no target name. This differs from the tunnel route, which uses the service's `hostname` or name. For `network_mode: host`, holo writes `holo.caddy.reverse_proxy: "<lan_ip>:<port>"` instead, because a host-mode container has no address on any Docker network. holo formats the target as a socket address, so an IPv6 `lan_ip` becomes `[2001:db8::10]:32400`. Without `lan_ip` it warns, as for tunnel routes.

"Own Caddy labels" means a label whose key matches caddy-docker-proxy's own matcher for the prefix: `holo.caddy`, `holo.caddy_<n>`, or one that starts with `holo.caddy.` or `holo.caddy_<n>.`. Any other label, such as `caddy_ingress_network` or `holo.caddyfile`, cancels no route.

### A label prefix of holo's own

The template sets `CADDY_DOCKER_LABEL_PREFIX: "holo.caddy"`. caddy-docker-proxy reads labels daemon-wide, so with the default prefix:
- holo's Caddy would serve sites from any container with `caddy*` labels, such as one set up for another Caddy on the same host;
- another Caddy would load holo's generated labels.

A prefix of holo's own keeps the two apart. Daemon-wide discovery stays, and v2.13.1 has no filter for it: any container with `holo.caddy*` labels adds a site, also one outside the direct network with a literal upstream. Docker copies an image's `LABEL`s onto its containers, so this covers every image the host runs, not only the user's own Compose files.

Such a label gets Caddy's own access, which is more than its container has:
- a `reverse_proxy` to `<name>-socket-proxy:2375` would publish the read-only Docker API, because Caddy is the one peer the proxy allows;
- a `file_server` rooted at `/data` would publish the certificate keys and the ACME account key;
- a label without a site key sets Caddy's global options, such as `admin`, `acme_ca` or `email`;
- a label with another service's hostname merges into that service's site block, so it can redirect, log or proxy its traffic;
- label values are Go templates with sprig's `env`, so they can read Caddy's environment.

So the trust is: run only images you trust on a host with the Caddy template. That is close to Dockflare's, whose `dockflare.*` labels also come from any container. The template and the README say it, and two rules limit the damage:
- the Caddy service's environment holds no secret, now or in `direct-dns-records`;
- the admin API is off (`CADDY_ADMIN: "off"`). v2.13.1 respects an `admin` option that the generated configuration holds, so a `holo.caddy` label can turn it on again; that is inside the trust above.

The prefix is fixed, not a preference. It is part of the label contract between holo and its template, and nothing differs between hosts.

### A preference for the direct network

`direct_network` (`HOLO_DIRECT_NETWORK`, default `holo_direct`) lives in `crates/holo-config/src/key.rs` beside `tunnel_network`, with the same validation. The ingress file declares it as an external network under the key `holo_direct`. When `direct_network` equals `docker_network`, the key is `default`, as for the tunnel network. `deploy.rs` creates each network that the plan uses with `docker network create --label holo.managed=true <name>`, in the order docker, tunnel, direct. It looks each one up by its exact name in the one `docker network ls` output it already reads, creates a name only once when two preferences share it, and `down` keeps them all.

A separate network keeps the services that Caddy reaches apart from the tunnel services. Reusing `tunnel_network` would give Caddy a way to every tunnel service.

### One controller check per kind of network

The controller label value `direct` attaches the container to the direct network, as `tunnel` does for the tunnel network. After `compose up -d`, holo runs the `docker ps` check once for each kind that has a wired route: `label=holo.ingress.controller=tunnel` for tunnel routes and `label=holo.ingress.controller=direct` for direct routes. The warning names the label it looked for.

### The `caddy` template

`crates/holo-docker/src/templates/caddy.yml`, version 1, defines two services for the name `<name>`:

- `<name>`: `lucaslorentz/caddy-docker-proxy:2.13.1`.
  - It runs as `${HOLO_UID}:${HOLO_GID}`, with `read_only: true`, `cap_drop: ["ALL"]`, `no-new-privileges`, and the sysctl `net.ipv4.ip_unprivileged_port_start: "0"`. That sysctl lets a user without root bind ports 80 and 443 in the container's own network namespace, so the container needs no capability.
  - It sets `CADDY_INGRESS_NETWORKS: "${HOLO_DIRECT_NETWORK}"` and `DOCKER_HOST: "tcp://<name>-socket-proxy:2375"`.
  - It publishes `80/tcp`, `443/tcp` and `443/udp` (HTTP/3) on all addresses.
  - It sets `CADDY_DOCKER_LABEL_PREFIX: "holo.caddy"`, and `XDG_CONFIG_HOME: "/data/config"` in place of the image's `/config`.
  - It bind-mounts one folder, `${HOLO_DATA_DIR}/<name>`, to `/data`. Caddy keeps its certificates and its ACME account under `/data/caddy`, and its saved configuration under `/data/config/caddy`. One folder means one ownership step and one backup archive, as for Dockflare.
  - It has the label `holo.ingress.controller: "direct"`.
  - It declares only the network `<name>_internal`, so holo adds the direct network and no default network. The direct network is Caddy's way out for ACME, so it must be a normal bridge. holo creates it as one; a network that the user made `internal` breaks certificates, which the README says.
- `<name>-socket-proxy`: `wollomatic/socket-proxy:1.14.0`, set up like Dockflare's: user `65534:${HOLO_DOCKER_GID}`, read-only, no capabilities, `-listenip=0.0.0.0` (its default is loopback, which Caddy can't reach), `-allowfrom=<name>`, and the Docker socket mounted read-only. It publishes no port, sets no per-container allow-list, and is only on `<name>_internal`, which is `internal: true`. Services that holo wires join only the direct network, so they cannot reach it.

The template sets `CADDY_ADMIN: "off"`. In standalone mode v2.13.1 loads the configuration in its own process through `caddy.Load` (`loader.go`, `pushLocal`), and `buildCaddyAdminConfig` in `cmd.go` disables the API when `CADDY_ADMIN` is `off`. So nothing needs the API, and a `holo.caddy.reverse_proxy: localhost:2019` label reaches nothing, unless another label sets the `admin` option. The live check in task 6.1 confirms that Caddy still serves routes.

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
-allowGET=(/v1\.[0-9]+)?/(_ping|info|events|containers/json|networks)
-allowHEAD=(/v1\.[0-9]+)?/_ping
```

The pinned moby client negotiates the API version from the `Api-Version` header of the ping, and this call path never asks for `/version`. socket-proxy 1.14.0 anchors each expression and matches the path without the query string. The review of this change confirmed both from the source.

### `--direct` on `holo docker new`

`--direct` joins the clap group of `--public` and `--private`, needs `--port`, and writes `holo.ingress: "direct"`. It conflicts with `--template`, as the other two do.

### Next steps after a `caddy` template

The `info` lines say to:
1. allow TCP 80, TCP 443 and UDP 443 to this host in its firewall and any port forwarding;
2. create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, and again after a restore: `install -d -o <uid> -g <gid> <data_dir>/<name>`. holo creates a missing bind source as the user who runs holo, which may not be `uid`;
3. create a DNS-only record for each direct hostname that points at this host's public address;
4. run `holo docker up`;
5. give services the labels `holo.ingress: direct` and `holo.port`, or create one with `holo docker new … --direct --port <port>`.

The DNS step goes away in `direct-dns-records`.

## Risks / Trade-offs

- **Published ports bypass the host firewall.** Docker opens published ports in its own iptables rules, past `ufw` and `firewalld`, so ports 80 and 443 are open once `up` starts Caddy, whatever the firewall says. The next steps and the README say so.
- **Equal network names remove the separation.** With `direct_network` equal to `tunnel_network` or to `docker_network`, Caddy shares a network with those services. holo allows it, because it is the user's choice, and the README says what it costs.
- **IPv6 host-mode targets.** holo creates `holo_direct` as an IPv4-only bridge, so Caddy cannot reach an IPv6 `lan_ip`, although holo formats it correctly. The README says to use an IPv4 `lan_ip` for direct host-mode services.
- **`caddy_ingress_network`** is a fixed label name, not under the prefix. It makes `{{upstreams}}` look only on that network, so holo warns when a direct service has it.
- **A direct route has no login.** It is outside every Cloudflare Access application, also a `*.<public_domain>` one, and its hostname appears in certificate transparency logs. Moving a service from `private` to `direct` removes its login. The README says so.
- **Ports 80 and 443 are taken.** If another program uses them, `compose up` fails for the Caddy service. That is Docker's normal error, and holo adds nothing.
- **Certificates need DNS first.** Caddy asks Let's Encrypt for a certificate when it sees the site. Until the record points at the host, the HTTP-01 challenge fails and Caddy retries with backoff. The next-steps lines say to create the record first.
- **A writable root is not needed.** caddy-docker-proxy v2.13.1 builds on Caddy v2.11.4 (its `go.mod`). Caddy keeps its storage and autosave under `XDG_DATA_HOME` and `XDG_CONFIG_HOME`, and its non-test code at v2.11.4 calls neither `os.TempDir` nor `os.CreateTemp`; the only search hits outside tests are `x509util.CreateTemplateData` calls. caddy-docker-proxy writes `Caddyfile.autosave` and a `.tmp` file next to it (`loader.go`), both under `XDG_CONFIG_HOME`, which is `/data/config`. So the template needs no `tmpfs`, and the live check in task 6.1 proves it.
- **The port sysctl is namespaced.** `net.ipv4.ip_unprivileged_port_start` is a `net.*` sysctl, so Docker allows it for a container with its own network namespace and refuses it with `network_mode: host`, which the template does not use. Docker 20.10 and later set it to `0` by default, so the template line only makes that explicit for runtimes that do not.
- **Labels with `{{` reach Compose.** Compose does not interpret `{{`. holo still writes `$` as `$$`, as it does for every value.

## Secrets

This change handles no secret. The template stores none, and holo writes only hostnames, ports and network names.
