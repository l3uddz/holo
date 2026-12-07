# Proposal: per-stack network isolation and cross-stack link networks

## Why

Today holo attaches every registered stack to one shared external default network (`docker_network`, default `holo`), every tunnel-routed service across all stacks to one shared `tunnel_network` (`holo_tunnel`), and every direct-routed service across all stacks to one shared `direct_network` (`holo_direct`). In addition, `dockflare-cloudflared` joins `default` (`holo`).

Because every stack shares both the default network and the ingress networks, any container in one stack can reach internal services in another stack, including services with no built-in authentication. Splitting services across stacks gives no network boundary.

This change delivers issue #496: stacks become isolated by default, controllers reach each stack through its own `--internal` ingress network, and services in different stacks can still talk when needed through explicit, least-privilege link networks.

## What Changes

- **Per-stack default networks.** For each registered stack `<stack>`, `.compose.auto.yml` sets `networks.default` to `<docker_network>_<stack>` (for example `holo_apps`, `holo_media`, `holo_infra`), created on `holo docker up` with `--label holo.managed=true --label holo.stack=<stack>`. Each stack default network stays a normal bridge with outbound internet access, so services inside the same stack keep talking to each other and reaching external services as before.
- **Per-stack `--internal` ingress networks.** Routed services in `<stack>` join `<tunnel_network>_<stack>` (`public` / `private`) or `<direct_network>_<stack>` (`direct`), created with `--internal`, `--label holo.managed=true`, `--label holo.ingress.network=tunnel|direct`, and `--label holo.stack=<stack>`. Marking ingress networks `--internal` ensures they never steal a container's default gateway from its stack network and never leak outbound internet access to an air-gapped container.
  - Non-controller stacks keep the Compose keys `holo_tunnel` and `holo_direct` in `.compose.auto.ingress.yml`.
  - Direct services (not in host network mode) also get the label `caddy_ingress_network: "<direct_network>_<stack>"` unless the service sets `caddy_ingress_network` itself, so Caddy (`caddy-docker-proxy`) resolves upstreams per stack without restarting or widening its socket-proxy allow-list.
  - On `holo docker up <stack>`, holo connects any non-host-mode controller container (`holo.ingress.controller=tunnel|direct`, running or stopped/restarting) not already attached to the stack's ingress network via `docker network connect` with zero downtime.
  - When planning a stack with a controller (such as `infra`), holo discovers existing managed per-stack ingress networks of registered stacks and declares them in `.compose.auto.ingress.yml` (deduplicated by Docker network name) so recreating the controller preserves every attachment. Discovery failure fails `up` (to avoid stripping controller networks) and warns on `config`.
- **Cross-stack link networks (`holo.networks`).** Services in different stacks that must communicate declare the label `holo.networks: "<name>[,<name>...]"` (for example `holo.networks: "postgres"`). holo writes `.compose.auto.networks.yml`, preserves `default: {}` when the service already uses it, and creates each `<docker_network>_link_<name>` external network with `--internal --label holo.managed=true --label holo.link=<name>`. Setting `holo.networks: "none"` (or leaving it empty) turns links off for a service, for example in `compose.local.yml`.
- **Distinct network prefixes and bidirectional collision checks.** `docker_network`, `tunnel_network`, and `direct_network` must be pairwise distinct on deploy and validation. holo also checks every network name a stack derives (default, tunnel, direct, link) in both directions against every other registered stack's derived names, the bare prefixes, `<docker_network>_link_*`, and managed template network names.
- **Template updates:**
  - **Dockflare template (v9 → v10):** remove `default: {}` from `<name>-cloudflared` (it already has outbound internet through `holo_<name>_egress`), keeping `cloudflared` off every stack's default network.
  - **Caddy template (v6 → v7):** add a non-internal `holo_<name>_egress` network (`<name>_egress`) to `<name>` so Caddy reaches Let's Encrypt independently of `--internal` direct networks. Warn on `up` and `config` if a managed Caddy file is still below v7 (for example hand-edited and skipped by `holo update`).
- **Updated duplicate-name messages.** Service names remain unique across registered stacks (for host-global `container_name`, `data_dir/<name>`, public route hostnames, and multi-network controller DNS); error and warning wording updates to reflect isolated stacks instead of shared `docker_network`.
- **Preferences (`holo config`):** No preference keys are added or removed. `docker_network` (`HOLO_DOCKER_NETWORK`, default `holo`), `tunnel_network` (`HOLO_TUNNEL_NETWORK`, default `holo_tunnel`), and `direct_network` (`HOLO_DIRECT_NETWORK`, default `holo_direct`) keep their names, validation, and defaults, and now act as distinct per-stack network prefixes.
- **Commands & generated files:**
  - New `holo agent networks` topic (added to `holo agent <topic>`) explaining stack isolation, ingress networks, `holo.networks`, when to choose each option, and when to ask the user.
  - New optional generated file `.compose.auto.networks.yml` in a stack root when at least one service uses `holo.networks`, layered between `.compose.auto.labels.yml` and `.compose.auto.ingress.yml`.
  - `.compose.auto.yml` and `.compose.auto.ingress.yml` keep their names and locations.
- **Documentation:** New GitHub Pages page `docs/networks.md` with clear explanations and worked examples, linked from `docs/SUMMARY.md`, `docs/README.md`, `README.md`, and cross-linked from the existing docs pages.

## Non-goals

- A legacy `shared` / flat-network preference or opt-out mode, or equal network prefixes. Per-stack isolation with distinct prefixes is the only model.
- Per-service default or per-service ingress bridge networks (which quickly exhaust Docker's default subnet pool).
- Optional `--internal` stack default networks (a service that needs no internet can still declare its own `internal: true` network in Compose).
- Host firewall (`iptables` / `nftables`) rules, or automatic removal of unused networks on `holo docker down`.
- Multiple `cloudflared` or Caddy instances per host.

## Compatibility

This is a breaking network-topology change for existing multi-stack deployments: stacks move from one shared `holo` / `holo_tunnel` / `holo_direct` network to per-stack `holo_<stack>`, `holo_tunnel_<stack>`, and `holo_direct_<stack>` networks, and the next `holo docker up` recreates containers to attach them to the new networks. Services in the same stack keep talking to each other unchanged, and `compose.local.yml` overrides referencing `default`, `holo_tunnel`, or `holo_direct` keep working. Any two services in different stacks that genuinely need to talk add `holo.networks: "<name>"`. Per the maintainer's decision, no public `docs/upgrade-notes.md` migration section is added for this change; commits use the Conventional Commits breaking-change footer.

## Issue

Closes #496.
