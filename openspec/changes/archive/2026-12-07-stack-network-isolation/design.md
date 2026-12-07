# Design: per-stack network isolation and cross-stack link networks

## Context

See `proposal.md` for motivation and `specs/` for observable behaviour.

Today:
- `crates/holo-docker/src/compose.rs` writes `.compose.auto.yml` with `networks.default` set to `config.docker_network()`.
- `crates/holo-docker/src/ingress.rs` writes `.compose.auto.ingress.yml` attaching routed services and controllers to scalar `tunnel_network` or `direct_network`.
- `crates/holo-docker/src/deploy.rs` creates `docker_network`, `tunnel_network`, and `direct_network` with `--label holo.managed=true`, and runs `docker ps` after `up -d` to check for running controllers.
- `crates/holo-docker/src/templates/dockflare.yml` (v9) puts `<name>-cloudflared` on `default` and `<name>_egress`.
- `crates/holo-docker/src/templates/caddy.yml` (v6) puts `<name>` only on `<name>_internal` and relies on `direct_network` for outbound ACME traffic.

### Facts verified against `caddy-docker-proxy` v2.13.1 source

Checked `generator/containers.go` and `generator/generator.go` in `lucaslorentz/caddy-docker-proxy@v2.13.1`:
1. In `getContainerIPAddresses`: when a container carries the label `caddy_ingress_network`, `overrideNetwork` is `true` and Caddy picks the container's IP from that exact network name, ignoring `CADDY_INGRESS_NETWORKS`.
2. In `getIngressNetworks`: when `CADDY_INGRESS_NETWORKS` is non-empty, Caddy calls only `NetworkList` (`GET /networks`), which `caddy-socket-proxy` already allows. When `CADDY_INGRESS_NETWORKS` is empty, Caddy falls back to `ContainerInspect` and `NetworkInspect`, which `caddy-socket-proxy` blocks.
3. Therefore, keeping `CADDY_INGRESS_NETWORKS: "${HOLO_DIRECT_NETWORK:?run it through holo docker}"` in `caddy.yml` (with a template comment explaining why it remains set even though no bare `holo_direct` network is created) while stamping `caddy_ingress_network: "<direct_network>_<stack>"` on every direct-routed container requires **no** change to `caddy-socket-proxy`'s allow-list and **no** restart of Caddy when a new stack adds direct routes.

## Goals / Non-Goals

**Goals:**
- Isolate stacks by default on both default networks and ingress networks (`holo_<stack>`, `holo_tunnel_<stack>`, `holo_direct_<stack>`).
- Keep network count O(stacks), well within Docker Engine's default bridge subnet pool for typical hosts.
- Zero tunnel/Caddy downtime when deploying a new app stack (`docker network connect` live, plus declarative reconciliation when `infra` deploys).
- Mark ingress and link networks `--internal` so they never hijack a container's default gateway (Docker picks default gateways alphabetically among non-internal networks) and never grant internet egress to an air-gapped container.
- Keep `holo.networks` link networks clean, opt-in, and least-privilege.
- Keep `holo docker config` read-only and non-mutating.

**Non-Goals:**
- Legacy flat-network compatibility toggle or equal network prefixes (`docker_network`, `tunnel_network`, `direct_network` must be pairwise distinct).
- New crate; everything fits inside existing `holo-config`, `holo-docker`, and `holo-agent` crates.
- Changing `holo-backup` (its helper runs with `--network none`; `view.rs` passes the stack's derived default network to `compose::stage_as`).

## Decisions

### 1. Network naming, prefix checks, collisions, and `holo.networks` (`crates/holo-docker/src/networks.rs`)

Add a focused module `crates/holo-docker/src/networks.rs` (no new crate) that owns:
- Derived network names from `(config, stack_name)` where `stack_name` is the registered stack name (`holo_config::is_stack_name`, guaranteed `[a-zA-Z0-9][a-zA-Z0-9_.-]*`):
  - Stack default: `stack_default(config, stack)` → `format!("{}_{stack}", config.docker_network())`
  - Stack ingress: `stack_ingress(config, stack, net)` → `format!("{}_{stack}", prefix)` where prefix is `tunnel_network` or `direct_network`
  - Link network: `link_name(config, name)` → `format!("{}_link_{name}", config.docker_network())`
- Distinct-prefix and bidirectional collision checking (`check_collisions(config, stack, link_names)`):
  1. Require `docker_network`, `tunnel_network`, and `direct_network` to be pairwise distinct. Equal prefixes would either collapse an ingress network onto a normal stack network (breaking isolation and controller discovery) or collapse tunnel and direct onto one network (breaking per-kind controller discovery labels). Checking at deploy/config time (rather than inside `holo config set`) allows users to rename preferences in any order and catches `HOLO_*` environment overrides.
  2. Collect **every** network name this stack derives: its default, its tunnel, its direct, and each of its `holo.networks` link names.
  3. Refuse any collision between:
     - any derived name of this stack and any derived default/tunnel/direct name of any other registered stack (bidirectional: deploying either `apps` or `tunnel_apps` fails);
     - any derived default/tunnel/direct name of this stack and `<docker_network>_link_*` (prevents a stack named `link_postgres` colliding with another stack's `holo.networks: postgres` without parsing other stacks' Compose files);
     - any derived default/tunnel/direct/link name of this stack and the bare `tunnel_network` or `direct_network` prefixes (prevents a stack named `tunnel` or `direct` from colliding with legacy shared networks);
     - any derived default/tunnel/direct/link name of this stack and managed template network names (`holo_<service>_internal`, `holo_<service>_egress` across registered stacks).
- Link network planning and `.compose.auto.networks.yml` rendering, write, and remove:
  - Constant `pub(crate) const FILE: &str = ".compose.auto.networks.yml";`
  - Label `const LABEL: &str = "holo.networks";`
  - Parses `holo.networks` from resolved `docker compose config --format json` output (after merging `compose.yml` and `compose.local.yml`):
    - Missing, empty (`""`), or `"none"` (after trimming whitespace): silent no-op.
    - Comma-separated entries (whitespace around commas trimmed); each entry must match `[a-z0-9][a-z0-9_-]*` (1 to 63 chars, same rule as `holo stack new` names). Duplicates deduplicated in sorted order (`BTreeSet`).
    - Any invalid entry (including an empty entry from `a,,b` or `a,`) returns an `anyhow::Error` naming the service and the allowed character rule, **never** echoing the invalid value.
    - If a service with valid `holo.networks` sets `network_mode` (any value, including `host`), warn (naming the service) and attach no link networks, matching `ingress.rs`.
  - Compose key in `.compose.auto.networks.yml`: `holo_link_<name>` with `name: "<docker_network>_link_<name>"` and `external: true`.
  - Preserves `default: {}` on each wired service if and only if the resolved service already has `networks.default`.
  - Writes `.compose.auto.networks.yml` atomically when non-empty, or removes an existing file and logs `removed .compose.auto.networks.yml: no service uses link networks`.

### 2. Per-stack ingress planning and controller wiring (`crates/holo-docker/src/ingress.rs`)

Extend `ingress.rs` while keeping every function below cognitive complexity 10:
- `Settings` receives:
  - `stack_name: &'a str`
  - `tunnel_network: &'a str` (`<tunnel_network>_<stack>`)
  - `direct_network: &'a str` (`<direct_network>_<stack>`)
  - `controller_networks: &'a ControllerNetworks` — discovered existing per-stack ingress networks of registered stacks for each `Net` kind, each as `ControllerNet { stack: String, name: String }` sorted by `stack`.
- For routed services (non-controller):
  - `public` / `private`: attach to key `holo_tunnel` (`name: "<tunnel_network>_<stack>"`, `external: true`).
  - `direct`: attach to key `holo_direct` (`name: "<direct_network>_<stack>"`, `external: true`).
  - For every non-host-mode `direct` service (both holo-wired routes and services with own `holo.caddy*` labels):
    - If the resolved service does **not** already set `caddy_ingress_network`, emit `caddy_ingress_network: "<direct_network>_<stack>"` in `.compose.auto.ingress.yml`.
    - If the resolved service already sets `caddy_ingress_network` to a value other than `<direct_network>_<stack>`, keep the existing warning (updated to say "this stack's direct network") and do not overwrite the user's label.
- For controllers (`holo.ingress.controller: tunnel` or `direct`):
  - Joins every network in `controller_networks` for its `Net` kind, plus this stack's own ingress network if this stack also wires routes of that kind.
  - **Deduplication by Docker network name:** if a discovered network has the same Docker name as this stack's own ingress network (e.g. a routed app inside `infra`), reuse the single key `holo_tunnel` / `holo_direct` so Compose never attaches the controller to the same Docker network under two keys.
  - Otherwise, each discovered network for registered stack `<other>` uses key `holo_tunnel_<other>` / `holo_direct_<other>`.
  - If no ingress networks exist yet for that kind (fresh `infra`), the controller gets no extra network entry yet — `dockflare-cloudflared` still has `holo_<name>_egress` and `caddy` has `holo_<name>_internal` + `holo_<name>_egress`.
- `Plan` exposes:
  - `own_networks`: which `Net` kinds this stack's non-controller services join (so `ensure_networks` creates only this stack's own ingress networks with `holo.stack=<this_stack>`, and never recreates another stack's missing network under `holo.stack=infra`).
  - `routes_on(net)`: whether this stack wired a route of `net`.

### 3. Deployment ordering, network creation, and live controller attachment (`crates/holo-docker/src/deploy.rs`)

- **Generated file order and snapshot:**
  - `compose::command` takes `Overrides { networks: bool, ingress: bool }` (replacing `IngressFile`) and appends `.compose.auto.labels.yml`, `.compose.auto.networks.yml`, and `.compose.auto.ingress.yml`.
  - `Deployment::generated_paths` includes `networks::FILE` so refusal and Ctrl-C rollback restore or remove all four hidden files atomically.
  - `down` omits `.compose.auto.networks.yml` and `.compose.auto.ingress.yml` during `docker compose down`, and removes both after Compose returns.
  - **Planning order in `prepare_host` and `validate`:**
    1. Plan `holo.networks` first (so an invalid `holo.networks` label fails early and clears any stale `.compose.auto.networks.yml` and `.compose.auto.ingress.yml` cleanly).
    2. Run `networks::check_collisions` with the planned link names (fail early before writing overrides).
    3. Write/remove `.compose.auto.networks.yml`.
    4. Discover controller networks (if this stack has a controller), plan and write/remove `.compose.auto.ingress.yml`.
    5. Warn if this stack holds a managed Caddy template file below version 7 (hand-edited before `holo update`), explaining that Caddy needs v7's egress network because direct networks are now `--internal`.
  - `validate` (`holo docker config`) runs `config --quiet` once more whenever either `.compose.auto.networks.yml` or `.compose.auto.ingress.yml` was written.
- **Discovering existing per-stack ingress networks for a controller stack:**
  - Only runs when the resolved configuration defines a service with `holo.ingress.controller: tunnel` or `direct`.
  - Runs `docker network ls --filter label=holo.managed=true --filter label=holo.ingress.network=<kind> --format {{.Name}}`.
  - Matches each name against `{prefix}_{registered_stack}` for every registered stack in `config.stacks()`.
  - **Failure handling:** during `holo docker up`, a failed `docker network ls` **fails `up`** (so `up infra` never silently recreates `cloudflared` or `caddy` with zero ingress networks). During `holo docker config`, a failed `docker network ls` logs a warning and continues with an empty discovered list so offline config checks still work.
- **Creating networks on `up` (`ensure_networks`):**
  - One `docker network ls --format {{.Name}}` call lists existing networks.
  - Creates missing networks in order:
    1. Stack default network: `docker network create --label holo.managed=true --label holo.stack=<stack> <default_net>` (normal bridge, outbound internet enabled).
    2. Link networks from `.compose.auto.networks.yml`: `docker network create --internal --label holo.managed=true --label holo.link=<name> <docker_network>_link_<name>`.
    3. This stack's own ingress networks from `.compose.auto.ingress.yml`: `docker network create --internal --label holo.managed=true --label holo.ingress.network=<kind> --label holo.stack=<stack> <net>`.
  - Never creates another stack's discovered network during `up infra` (so a vanished network never gets the wrong `holo.stack=infra` label).
- **Live controller attachment on `up`:**
  - When a stack uses its own per-stack ingress network `<net>` of kind `<kind>` (`tunnel` or `direct`, for either holo-wired routes or own `dockflare.*` / `holo.caddy*` labels):
    1. Right after `ensure_networks` (before `docker compose up -d`), list all controller containers (running, stopped, or restarting — **not** filtered to `status=running` so a restarting controller is still attached):
       `docker ps -a --filter label=holo.ingress.controller=<kind> --format {{.ID}}\t{{.Networks}}`
    2. Skip any container whose `Networks` is `host`, `none`, or starts with `container:` (host/shared network mode cannot attach bridges), and skip any container whose comma-separated `Networks` already contains `<net>`.
    3. For each remaining container ID, run `docker network connect <net> <id>` (logging at debug; a failure warns without aborting `up`).
  - After `docker compose up -d`, `check_controller` still runs when the stack wired at least one route of `kind` and warns if no *running* controller exists.

### 4. Template updates (`crates/holo-docker/src/templates/` & `scaffold.rs`)

- **`dockflare.yml` (v9 → v10):**
  - Remove `default: {}` from `"__NAME__-cloudflared"`'s `networks:`, leaving `"__NAME___egress": {}`.
  - Update comments to explain that cloudflared reaches Cloudflare and Dockflare's UI via `holo_<name>_egress` and joins each routed stack's `--internal` tunnel network.
  - Bump `Template::Dockflare` version to `10` and update the pinned SHA-256 in `scaffold.rs`.
- **`caddy.yml` (v6 → v7):**
  - Add `"__NAME___egress"` (`name: "holo___NAME___egress"`, normal non-internal bridge) and attach `"__NAME__"` to both `"__NAME___internal": {}` and `"__NAME___egress": {}`.
  - Keep `CADDY_INGRESS_NETWORKS: "${HOLO_DIRECT_NETWORK:?run it through holo docker}"` with a comment explaining why it stays set (keeps `caddy-docker-proxy` on `/networks` only while `caddy_ingress_network` overrides per container), and keep `caddy-socket-proxy`'s allow-list unchanged.
  - Bump `Template::Caddy` version to `7` and update the pinned SHA-256 in `scaffold.rs`.

### 5. `holo-agent` guidance & GitHub Pages documentation

- **`crates/holo-agent`:**
  - Add `Topic::Networks` (`crates/holo-agent/topics/networks.md`) to `holo agent <topic>`.
  - Update `overview.md`, `stacks.md`, `services.md`, `routes.md`, `overrides.md`, and `env.md`.
  - `networks.md` gives coding agents explicit decision rules on when to keep services in the same stack, when to create/choose a separate stack, when to use `holo.networks`, when to ask the user first (stack choice, any cross-stack `holo.networks` link, any `holo.ingress` choice), and what never to do by hand.
- **GitHub Pages docs (`docs/`):**
  - Add `docs/networks.md`, listed in `docs/SUMMARY.md`, `docs/README.md`, and `README.md`, with plain-English explanations, a "Which option should I use?" table, worked examples (`apps` + `media`, why `--internal` ingress networks still let Plex reach the internet via `holo_media`, linking two services with `holo.networks`, multiple links, `holo.networks: "none"`), and troubleshooting (including Docker's default ~31-network address pool math, `default-address-pools`, removing unused old networks, and hand-set `caddy_ingress_network`).
  - Update `docs/stacks.md`, `docs/deploy.md`, `docs/routes.md`, `docs/services.md`, `docs/dockflare.md`, `docs/caddy.md`, `docs/configuration.md`, `docs/agents.md`, and `AGENTS.md`.

### 6. Secrets & safety

- No secret values are read or logged by `networks.rs` or `ingress.rs`.
- Errors on invalid `holo.networks` values name only the service and the allowed character rule, never the raw label value.
- `docker compose config --format json` output remains strictly in memory and is never printed or logged.
- Every generated YAML key and value goes through `compose::yaml_string` (quoted with `$` escaped as `$$`).

## Risks / Trade-offs

- **Docker default address pool (~31 bridge networks):** Including `bridge` (1), template networks (5 with `holo_caddy_egress`), and any old unremoved networks or service-local networks, a default Docker daemon fits roughly **6–8 routed stacks** before hitting `all predefined address pools have been fully subnetted`. Document removing old unused networks (`docker network rm`) and configuring `default-address-pools` in `/etc/docker/daemon.json` in `docs/networks.md`.
- **Stopped containers during migration:** When moving an existing stack from `holo` to `holo_<stack>`, verify in `docker_real.rs` whether Compose recreates a stopped container whose `networks.default` external name changed; if Compose leaves a stopped container on `holo`, note `holo docker down <stack> && holo docker up <stack>` or address it in the deployment flow.
- **Hand-edited Caddy v6 template:** A user who edited `caddy/compose.yml` by hand keeps v6 across `holo update` and lacks `caddy_egress`, which would leave Caddy on `--internal` networks only. Logging an explicit warning on `up`/`config` when a managed Caddy template is below v7 prevents silent outages.
- **Concurrent runs:** Running `holo docker up infra` and `holo docker up apps` simultaneously can race between discovery and live attach (holo has no host-wide deploy lock). Out of scope.
