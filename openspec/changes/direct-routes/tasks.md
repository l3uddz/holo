# Tasks

## 1. Facts to verify before the template is final

These tasks write no code. Record each result in design.md, and correct the specs if a result contradicts them.

- [ ] 1.1 Confirm the socket-proxy allow-list:
  - From the moby client that caddy-docker-proxy v2.13.1 pins in `go.mod`, find the exact paths it sends for ping with version negotiation, `Info`, `NetworkList`, `ContainerList` and `Events`, and whether it calls `/version`.
  - Check in the `wollomatic/socket-proxy` 1.14.0 README that the expressions match the whole path without the query string.

  Verify by recording the paths and the final expressions in design.md. Commit: `docs(openspec): record the socket proxy allow-list for caddy`
- [ ] 1.2 Confirm that caddy-docker-proxy v2.13.1 runs as a user without root, with a read-only root filesystem, and binds ports 80 and 443 with only the sysctl `net.ipv4.ip_unprivileged_port_start=0`. Check the Caddy source for every write outside `XDG_DATA_HOME` and `XDG_CONFIG_HOME`, such as a temp directory or the autosave path, and Docker's list of namespaced sysctls. Verify by recording the result in design.md. If a write needs it, add a `tmpfs` to the template plan. Commit: `docs(openspec): record how caddy runs without root`

## 2. Preference

- [ ] 2.1 Add `direct_network` (`HOLO_DIRECT_NETWORK`, default `holo_direct`) to `crates/holo-config/src/key.rs` beside `tunnel_network`, with the same validation. Update the key-list tests and the end-to-end test of exported defaults in `crates/holo/tests/cli.rs`. Verify with `cargo test -p holo-config` and `cargo test -p holo --test cli`. Commit: `feat(config): add the direct_network preference`

## 3. Direct routes in the ingress plan

- [ ] 3.1 In `crates/holo-docker/src/ingress.rs`:
  - add the kind `direct`, with its network, its "own labels" rule (`caddy`, `caddy.`, `caddy_`) and its labels;
  - add the controller value `direct`;
  - declare `holo_direct` in the rendered file when a service joins it;
  - write `caddy.reverse_proxy: "<lan_ip>:<port>"` for host mode;
  - change the unset-domain `info` line to say that holo skips routes.

  Keep every function below cognitive complexity 10, for example with a small per-kind helper.

  Unit-test these cases:
  - a direct route on the default network;
  - a direct route with its own networks;
  - `direct_network` equal to `docker_network`;
  - host mode with and without `lan_ip`;
  - own `caddy*` labels, and `caddy*` labels on a tunnel route;
  - `dockflare.*` labels on a direct route;
  - a direct controller;
  - a stack with both tunnel and direct routes;
  - `funnel` as the unknown intent, in place of `direct` in the existing test.

  Verify with `cargo test -p holo-docker`. Commit: `feat(docker): plan direct routes through caddy`
- [ ] 3.2 In `crates/holo-docker/src/deploy.rs`, create `direct_network` on `up` when the plan uses it, after the tunnel network. Run the controller check once for each kind with a wired route, tunnel first, with a warning that names the label.

  Add end-to-end tests in `crates/holo/tests/cli.rs`:
  - `up` with one direct service creates `holo_direct` and runs only the direct `docker ps` check;
  - `up` with both kinds runs both checks in order;
  - `up` with only a direct controller creates the network and runs no `docker ps`.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): create the direct network and check for caddy on up`

## 4. `holo docker new`

- [ ] 4.1 Add `--direct` to the clap group of `--public` and `--private`, writing `holo.ingress: "direct"`. Add end-to-end tests for `--direct --port 32400`, for `--direct` without `--port`, and for `--direct --public`. Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): add --direct to holo docker new`
- [ ] 4.2 Add the `caddy` template at version 1 as `crates/holo-docker/src/templates/caddy.yml`, as design.md describes, with comments in the style of the Dockflare template. Pin its hash in `template_versions_match_their_text`, and add the next-steps `info` lines.

  Tests:
  - unit-test the rendered services, networks, user, sysctl, ports, volumes, environment and label;
  - end-to-end-test `holo docker new core caddy --template caddy`, its next steps, and the unknown template `traefik`.

  Check the rendered file with a real `docker compose config` in a temporary stack, and start no container. Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): add the caddy template`

## 5. Documentation and specs

- [ ] 5.1 Update README.md:
  - the ingress section: `direct`, `holo.port`, own `caddy*` labels, host mode, and the direct controller;
  - the preferences table: `direct_network`;
  - the `holo docker new` section: `--direct` and `--template caddy`;
  - a short "Direct routes" section: the caddy template, ports 80 and 443, the DNS-only record made by hand for now, and certificates;
  - the roadmap line, which keeps only the DNS records.

  Update AGENTS.md where it lists the templates or describes `ingress.rs`, and the Purpose of `openspec/specs/service-ingress/spec.md` when the delta specs are synced. Verify with `typos` and by reading the sections. Commit: `docs(readme): describe direct routes through caddy`

## 6. Check and archive

- [ ] 6.1 Run `mise run ci` and `openspec validate --all --strict`. Sync the delta specs into `openspec/specs/`, and archive the change. Commit: `docs(openspec): archive direct-routes`
