# Proposal: direct routes through Caddy

## Why

Some services must not pass through Cloudflare's proxy or tunnel, for example media streaming such as Plex. They need a direct route on ports 80 and 443 of the host, at a hostname such as `plex.example.com`. Today holo plans only tunnel routes, so the user has to write Caddy labels by hand on every host.

This change is the first half of issue #6: the route itself. The second half, the DNS records that holo creates in Cloudflare, is a separate change (`direct-dns-records`), because it is the only part that writes to the user's Cloudflare zone and it needs its own decisions. Until that change lands, the user creates the DNS record by hand. Only the second change closes #6.

## What Changes

- **New intent `holo.ingress: direct`.** With `holo.port`, holo writes the caddy-docker-proxy labels `holo.caddy: <service>.<public_domain>` and `holo.caddy.reverse_proxy: "{{upstreams <port>}}"`, and `holo.ingress.hostname`, into `compose.auto.ingress.yml`. It attaches the service to the new direct network.
- **A label prefix of holo's own.** holo's Caddy reads labels with the prefix `holo.caddy`, not `caddy`, so it never mixes with another Caddy on the same host.
- **Own Caddy labels win.** A direct service that already has `holo.caddy*` labels gets the direct network only, as own `dockflare.*` labels do for tunnel routes.
- **Host-mode services.** A direct service with `network_mode: host` gets `holo.caddy.reverse_proxy: "<lan_ip>:<port>"`, with brackets around an IPv6 address, and no network, as tunnel routes use `lan_ip`.
- **New controller label value `holo.ingress.controller: direct`.** holo attaches such a container to the direct network, and `holo docker up` warns when direct routes exist but no running container has the label.
- **New preference `direct_network`** (`HOLO_DIRECT_NETWORK`, default `holo_direct`): the Docker network that direct services and Caddy share. `holo docker up` creates it when the plan uses it, as it does for `tunnel_network`.
- **New built-in template `caddy`** for `holo docker new <group> <name> --template caddy`: caddy-docker-proxy and a Docker socket proxy with a read-only allow-list. Caddy publishes TCP 80, TCP 443 and UDP 443, runs as `uid:gid`, and keeps its certificates and configuration in `${HOLO_DATA_DIR}/<name>`.
- **New option `--direct`** on `holo docker new`, beside `--public` and `--private`, with `--port`.
- **Log wording.** Messages that said "tunnel" now cover both kinds of route. Scripts that match holo's stderr see these changes:
  - the `info` line for a stack without `public_domain` says that holo skips routes, and `holo docker config` logs `validating configuration with routes`;
  - route warnings (unknown intent, bad port, name that is not a hostname, other `network_mode`, missing `lan_ip`) end in `no route` instead of `no tunnel route`, and the unknown-intent warning lists `direct`;
  - the duplicate-service warning names `direct_network` too;
  - a failed controller check names the label it looked for;
  - `--port` without a route option says `--port needs --public, --private or --direct`.

Generated files: `compose.auto.ingress.yml` gains Caddy labels and the `holo_direct` network key. No file is added or removed.

## Non-goals

- DNS records. They belong to `direct-dns-records`.
- Caddy behind an access gateway. Private routes go through the tunnel.
- Updating anything when the public IP changes.
- A Caddyfile of holo's own, or any Caddy setting besides the two labels. Users set more with their own `holo.caddy*` labels.

## Compatibility

Existing stacks deploy the same way. A stack without `holo.ingress: direct` and without the `direct` controller label gets the same `compose.auto.ingress.yml` and the same `docker` commands as before. `holo.ingress: direct` was an unknown value before, which warned and wired no route; now it wires a route. No migration note is needed.

## Issue

Part of #6. This change does not close it.
