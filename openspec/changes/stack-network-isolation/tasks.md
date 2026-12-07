# Tasks

## 1. Per-stack network naming, collision checks, and `holo.networks` link planning

- [ ] 1.1 Update preference descriptions in `crates/holo-config/src/key.rs` (`docker_network`, `tunnel_network`, `direct_network`) so they describe per-stack network prefixes. Verify with `cargo test -p holo-config`. Commit: `docs(config): describe network preferences as per-stack prefixes`
- [ ] 1.2 Add `crates/holo-docker/src/networks.rs` with:
  - derived network name helpers: `stack_default` (`<docker_network>_<stack>`), `stack_ingress` (`<tunnel_network|direct_network>_<stack>`), and `link_name` (`<docker_network>_link_<name>`);
  - `check_collisions`: require `docker_network`, `tunnel_network`, and `direct_network` to be pairwise distinct, and check every network derived by this stack (default, tunnel, direct, link) bidirectionally against every other registered stack's derived default/tunnel/direct names, `<docker_network>_link_*`, bare `tunnel_network`/`direct_network`, and managed template networks (`holo_<svc>_internal` / `holo_<svc>_egress`);
  - pure planning and rendering for `.compose.auto.networks.yml` from resolved `holo.networks` labels (`""` / `"none"` silent; comma-separated lowercase `[a-z0-9][a-z0-9_-]*` up to 63 chars deduplicated and sorted; invalid value errors naming the service without echoing the value; `network_mode` warns and skips; preserves `default: {}` when used).
  Keep every production function below cognitive complexity 10. Add unit tests covering valid single/multiple links, deduplication, `none`/empty override, own-networks-only services, invalid values without leaking raw values, `network_mode` warnings, quoting/`$` escaping, atomic write/remove, equal-prefix refusal, and bidirectional collision detection (`apps` vs `tunnel_apps`, `link_postgres`, bare `tunnel`/`direct`, template names). Verify with `cargo test -p holo-docker`. Commit: `feat(docker): add per-stack network naming and holo.networks planner`

## 2. Per-stack default and ingress networks

- [ ] 2.1 Update `crates/holo-docker/src/compose.rs` to replace `IngressFile` with `Overrides { networks: bool, ingress: bool }` so `compose::command` appends `-f .compose.auto.networks.yml` before `-f .compose.auto.ingress.yml` when written. Update unit tests in `compose.rs`. Verify with `cargo test -p holo-docker`. Commit: `refactor(docker): support .compose.auto.networks.yml in compose invocations`
- [ ] 2.2 Update `crates/holo-docker/src/ingress.rs` for per-stack ingress networks and multi-homed controllers:
  - pass `stack_name`, `tunnel_network`, `direct_network`, and discovered `controller_networks` in `Settings`;
  - keep Compose keys `holo_tunnel` and `holo_direct` for non-controller stacks pointing at `<tunnel_network>_<stack>` and `<direct_network>_<stack>`;
  - emit `caddy_ingress_network: "<direct_network>_<stack>"` on non-host-mode direct services (including services with own `holo.caddy*` labels) unless the service already sets `caddy_ingress_network`, and compare `upstream_warning` against `<direct_network>_<stack>`;
  - attach `holo.ingress.controller: tunnel|direct` services to all discovered registered-stack ingress networks of that kind plus this stack's own ingress network if it wires routes of that kind, deduplicating by Docker network name (reusing `holo_tunnel`/`holo_direct` when the controller's own stack has routed services), and writing nothing when none exist yet;
  - expose which `Net` kinds this stack's own services join (`own_networks`) separately from discovered networks.
  Update and add unit tests in `ingress.rs` (including controller + routed service deduplication in the same stack). Verify with `cargo test -p holo-docker`. Commit: `feat(docker)!: plan per-stack ingress networks and multi-network controllers` (with `BREAKING CHANGE:` footer)
- [ ] 2.3 Update `crates/holo-docker/src/deploy.rs`, `crates/holo-docker/src/lib.rs`, and `crates/holo-docker/src/stacks.rs`:
  - stage `.compose.auto.yml` (and backup view in `resolved_for_backup`) with `<docker_network>_<stack>`;
  - plan `holo.networks` and run `networks::check_collisions` before writing overrides, clearing stale `.compose.auto.networks.yml` and `.compose.auto.ingress.yml` on ordinary errors and restoring all four hidden files via `Snapshot` on refusal or Ctrl-C;
  - discover existing `holo.managed=true` + `holo.ingress.network=tunnel|direct` networks for registered stacks only when the current stack defines a controller (failing `up` if discovery fails; warning and continuing on `config`);
  - warn on `up` and `config` when the stack holds a managed Caddy template below version 7;
  - in `ensure_networks`, create only missing stack default (`--label holo.managed=true --label holo.stack=<stack>`), missing link networks (`--internal --label holo.managed=true --label holo.link=<name>`), and missing own per-stack ingress networks (`--internal --label holo.managed=true --label holo.ingress.network=<kind> --label holo.stack=<stack>`), never creating another stack's discovered network;
  - before `docker compose up -d`, list controllers with `docker ps -a --filter label=holo.ingress.controller=<kind> --format {{.ID}}\t{{.Networks}}`, skip `host`/`none`/`container:` and already-connected controllers, and run `docker network connect <net> <id>` for the rest (warning on failure);
  - update duplicate service name error/warning wording in `lib.rs`, `deploy.rs`, and `stacks.rs` comments.
  Update tests and fakes in `crates/holo/tests/cli.rs`, `crates/holo/tests/dns.rs`, and `crates/holo/tests/images.rs`, adding end-to-end tests for per-stack default/ingress networks, `--internal` flags and labels, live `docker network connect` (running, stopped/restarting, already-attached, host-mode skipped), controller discovery on `infra` (and `up` failure when discovery fails), `holo.networks` create/remove/rollback/validation, equal-prefix and bidirectional collision refusal, and outdated Caddy v6 warning. Verify with `cargo test -p holo-docker` and `cargo test -p holo`. Commit: `feat(docker)!: isolate stack networks and attach controllers on up` (with `BREAKING CHANGE:` footer)

## 3. Built-in templates

- [ ] 3.1 Update `crates/holo-docker/src/templates/dockflare.yml` (bump `Template::Dockflare` version 9 → 10) to remove `default: {}` from `<name>-cloudflared` (it uses `<name>_egress`) and update its comments. Update `crates/holo-docker/src/templates/caddy.yml` (bump `Template::Caddy` version 6 → 7) to add `<name>_egress` (`name: "holo_<name>_egress"`) to `<name>` for Let's Encrypt traffic, add a comment explaining why `CADDY_INGRESS_NETWORKS` remains set, and update its comments. Update pinned SHA-256 hashes and template tests in `crates/holo-docker/src/scaffold.rs` (and `crates/holo/tests/cli.rs` if affected), and check both rendered templates with a real `docker compose config` in a temporary directory. Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): isolate dockflare cloudflared and add caddy egress network`

## 4. Coding agent guidance (`holo agent`)

- [ ] 4.1 Add `Topic::Networks` (`crates/holo-agent/topics/networks.md`) to `crates/holo-agent`, and update `overview.md`, `stacks.md`, `services.md`, `routes.md`, `overrides.md`, and `env.md`:
  - explain per-stack default networks, per-stack `--internal` ingress networks, and `holo.networks` cross-stack links;
  - give explicit rules on **when to use each option and when to ask the user** (keep sibling services in the same stack by default; ask which stack when multiple non-infra stacks exist or trust boundaries matter; always ask before adding a `holo.networks` cross-stack link, naming both services, both stacks, and the proposed link name; always ask which `holo.ingress` kind to use; never create/attach `holo_*` networks or set `caddy_ingress_network` by hand).
  Add/update tests in `crates/holo-agent` and `crates/holo/src/main.rs` (ensuring every `holo ...` command in the new topic parses). Verify with `cargo test -p holo-agent` and `cargo test -p holo`. Commit: `feat(agent): add networks topic with isolation and decision guidance`

## 5. GitHub Pages documentation and repository guide

- [ ] 5.1 Add `docs/networks.md` with clear, plain-English explanations and worked examples:
  - how per-stack isolation works (`holo_<stack>`) with a concrete two-stack example (`apps` and `media`);
  - how per-stack `--internal` ingress networks (`holo_tunnel_<stack>`, `holo_direct_<stack>`) prevent cross-stack lateral movement while keeping full outbound internet for apps via their stack default network (for example media metadata lookups);
  - how to connect two services across stacks with `holo.networks` (both in `compose.yml` and with `holo docker override`), using multiple links, and turning links off with `holo.networks: "none"`;
  - a "Which option should I use?" decision table and "If something goes wrong" section (including Docker's ~31-network default pool math — ~6–8 routed stacks before `default-address-pools`, removing unused old networks, and hand-set `caddy_ingress_network`).
  Add `docs/networks.md` to `docs/SUMMARY.md`, `docs/README.md` (plus new terms under "Words holo uses"), and `README.md`. Update `docs/stacks.md`, `docs/deploy.md`, `docs/routes.md`, `docs/services.md`, `docs/dockflare.md`, `docs/caddy.md`, `docs/configuration.md`, `docs/agents.md`, and `AGENTS.md` (including `networks.rs` in the layout list). Verify with `mise run docs`, `mise run links`, and `typos`. Commit: `docs(docker): add networks guide with examples and update docs`

## 6. Real-Docker integration tests and verification

- [ ] 6.1 Update `crates/holo/tests/docker_real.rs` to set `docker_network = <prefix>`, `tunnel_network = <prefix>-tunnel`, and `direct_network = <prefix>-direct` (so every network starts with `holo-it-<random>` and `Drop` removes all networks matching that prefix), and add real-Docker integration tests verifying:
  - two isolated stacks (`a` and `b`) get separate `<prefix>_a` and `<prefix>_b` networks and cannot reach each other;
  - two tunnel-routed services in different stacks get separate `--internal` tunnel networks and cannot reach each other, while a controller container (including one that was stopped during `up`) is attached to both and reaches both;
  - adding `holo.networks: "shared"` lets two services in different stacks reach each other over `--internal` `<prefix>_link_shared` without exposing other services in either stack, while preserving outbound connectivity on their stack default network;
  - a stopped container from a prior network is verified on migration to `<prefix>_<stack>`.
  Verify compilation with `cargo test -p holo --test docker_real --no-run`. Commit: `test(docker): verify stack isolation and link networks against real docker`
- [ ] 6.2 Run `mise run ci` and `openspec validate --all --strict`. Sync the delta specs into `openspec/specs/`, archive the change, and run `openspec validate --all --strict` and `mise run ci` again on the final tree. Commit: `docs(openspec): archive stack-network-isolation`
