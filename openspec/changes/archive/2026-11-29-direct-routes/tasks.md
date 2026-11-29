# Tasks

## 1. Fact to verify before the template is final

The review of this change already confirmed the Docker calls, the socket-proxy matching, the image layout and the autosave path from the source. This task writes no code.

- [x] 1.1 Confirm that Caddy v2 in caddy-docker-proxy v2.13.1 writes nothing outside `XDG_DATA_HOME` and `XDG_CONFIG_HOME`, such as a temp folder, so that `read_only: true` holds. Also confirm that `net.ipv4.ip_unprivileged_port_start` is a namespaced sysctl that Docker allows for a container on a bridge network. Verify by recording the result in design.md. If something writes elsewhere, add a `tmpfs` to the template plan. Commit: `docs(openspec): record how caddy runs without root`

## 2. Preference

- [x] 2.1 Add `direct_network` (`HOLO_DIRECT_NETWORK`, default `holo_direct`) to `crates/holo-config/src/key.rs` beside `tunnel_network`, with the same validation. Update the key-list tests and the end-to-end test of exported defaults in `crates/holo/tests/cli.rs`. Verify with `cargo test -p holo-config` and `cargo test -p holo --test cli`. Commit: `feat(config): add the direct_network preference`

## 3. Direct routes in the ingress plan

- [x] 3.1 In `crates/holo-docker/src/ingress.rs`:
  - add the kind `direct`, with its network, its "own labels" rule (the `holo.caddy` matcher of design.md) and its `holo.caddy` labels;
  - add the controller value `direct`;
  - declare `holo_direct` in the rendered file when a service joins it;
  - write `holo.caddy.reverse_proxy` for host mode as a socket address, with brackets around an IPv6 `lan_ip`;
  - change the unset-domain `info` line to say that holo skips routes.

  Keep every function below cognitive complexity 10, for example with a small per-kind helper.

  Unit-test these cases:
  - a direct route on the default network;
  - a direct route with its own networks;
  - `direct_network` equal to `docker_network`;
  - host mode with an IPv4 `lan_ip`, with `2001:db8::10` (`[2001:db8::10]:32400`), and without `lan_ip`;
  - own `holo.caddy`, `holo.caddy_0` and `holo.caddy.<key>` labels; `holo.caddy*` labels on a tunnel route; and `caddy`, `caddy_ingress_network` and `holo.caddyfile`, which cancel nothing;
  - `dockflare.*` labels on a direct route;
  - a direct controller;
  - a stack with both tunnel and direct routes;
  - `funnel` as the unknown intent, in place of `direct` in the existing test.

  Verify with `cargo test -p holo-docker`. Commit: `feat(docker): plan direct routes through caddy`
- [x] 3.2 In `crates/holo-docker/src/deploy.rs`, create `direct_network` on `up` when the plan uses it, after the tunnel network, looked up by exact name in the one `docker network ls` output, and each name only once. Run the controller check once for each kind with a wired route, tunnel first, with a warning that names the label.

  Add end-to-end tests in `crates/holo/tests/cli.rs`:
  - `up` with one direct service creates `holo_direct` and runs only the direct `docker ps` check;
  - `up` with both kinds runs both checks in order;
  - `up` with only a direct controller creates the network and runs no `docker ps`;
  - `up` with `tunnel_network` and `direct_network` both `holo_edge` creates it once;
  - `down` creates and removes no network.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): create the direct network and check for caddy on up`

## 4. `holo docker new`

- [x] 4.1 Add `--direct` to the clap group of `--public` and `--private`, writing `holo.ingress: "direct"`. Add end-to-end tests for `--direct --port 32400`, for `--direct` without `--port`, and for `--direct --public`. Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): add --direct to holo docker new`
- [x] 4.2 Add the `caddy` template at version 1 as `crates/holo-docker/src/templates/caddy.yml`, as design.md describes, with comments in the style of the Dockflare template. Pin its hash in `template_versions_match_their_text`, and add the next-steps `info` lines of design.md.

  Tests:
  - unit-test the rendered services, networks, user, sysctl, ports, the one volume, the environment (label prefix, `XDG_CONFIG_HOME`, ingress networks, `DOCKER_HOST`), the controller label, and the socket proxy's `-listenip`, `-allowfrom` and allow-list without `version`;
  - end-to-end-test `holo docker new core caddy --template caddy`, its next steps, and the unknown template `traefik`.

  Check the rendered file with a real `docker compose config` in a temporary stack, and start no container. Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): add the caddy template`

## 5. Documentation and specs

- [x] 5.1 Update README.md:
  - the ingress section: `direct`, `holo.port`, own `holo.caddy` labels with their numeric suffixes such as `holo.caddy_0`, host mode, and the direct controller;
  - the preferences table: `direct_network`;
  - the `holo docker new` section: `--direct` and `--template caddy`;
  - a short "Direct routes" section:
    - the caddy template;
    - TCP 80, TCP 443 and UDP 443 in the firewall;
    - the data folder owned by `uid:gid` before the first `up`;
    - the DNS-only record, made by hand for now, and certificates;
    - that the direct network must not be `internal`;
    - that Caddy reads `holo.caddy*` labels from every container and image on the host, what such a label can reach, and that the Caddy service's environment holds no secret;
    - that published ports bypass `ufw` and `firewalld`;
    - that a direct route has no Cloudflare Access login and its hostname is public in certificate logs;
    - what equal network names cost, and that a direct host-mode service needs an IPv4 `lan_ip`;
  - the roadmap line, which keeps only the DNS records.

  Update AGENTS.md where it lists the templates or describes `ingress.rs`, and the Purpose of `openspec/specs/service-ingress/spec.md` when the delta specs are synced. Verify with `typos` and by reading the sections. Commit: `docs(readme): describe direct routes through caddy`

## 6. Live check and archive

- [x] 6.1 After the maintainer agrees, check the template on the test server, with a release-like build installed only for the test and removed afterwards:
  - confirm that TCP 80 and 443 and UDP 443 are free there;
  - create the Caddy service and one direct whoami service in a throwaway stack;
  - create a DNS-only record by hand;
  - confirm that Caddy starts without root, writes only under its data folder, finds the service through the socket proxy, gets a certificate, and answers over HTTPS and HTTP/3, with the admin API off;
  - remove the throwaway stack, the record, and only the networks that the test created, afterwards.

  Record the result in the PR, apart from the local checks. No commit.
- [x] 6.2 Run `mise run ci` and `openspec validate --all --strict`. Sync the delta specs into `openspec/specs/`, archive the change, and run `openspec validate --all --strict` again on the final tree. Commit: `docs(openspec): archive direct-routes`
