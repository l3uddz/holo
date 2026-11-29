# Tasks

## 1. Facts to verify before the template is final

These tasks write no code. Record each result in design.md, and correct the specs if a result contradicts them.

- [x] 1.1 Confirm the socket-proxy allow-list. From the docker-py version that Dockflare v3.1.6 pins (`requirements.txt`), find the exact paths it sends for API negotiation, ping, `containers.list`, `containers.get` and `events`, including whether `/version` is unversioned. Check the regexes in design.md against them, and check in the `wollomatic/socket-proxy` 1.14.0 README how it matches (anchoring, query strings) and how `-allowfrom` resolves a hostname. Verify by recording the paths and the final regexes in design.md. Commit: `docs(openspec): record the socket proxy allow-list for dockflare`
- [x] 1.2 Confirm that Dockflare needs no write call in external mode without the email add-on. Search the v3.1.6 source for every Docker client use, not only `docker_client.<a>.<b>`, including `from_env`, `.api.`, `exec_run`, `.logs(`, `.restart(`, `.start(`, `.stop(`, `.remove(` and other client variables. Also check that no network-membership filter drops containers when `CLOUDFLARED_NETWORK_NAME` is `None`, for example in `reconciler.py` and around `SCAN_ALL_NETWORKS`. Verify by listing each call and its guard in design.md. Commit: `docs(openspec): record the docker calls of dockflare`
- [x] 1.3 Decide the Redis major. Check whether Dockflare's v3.1.6 changelog or code needs anything newer than Redis 7. Keep `redis:7-alpine`, as upstream does, unless a reason turns up. Verify by recording the decision in design.md. Commit: `docs(openspec): record the redis version for dockflare`

## 2. Tunnel controllers in the ingress plan

- [x] 2.1 In `crates/holo-docker/src/ingress.rs`, treat `holo.ingress.controller: tunnel` as "tunnel network only", before every other route check, in a helper that keeps `plan_service` below cognitive complexity 10. A labelled service with any `network_mode` gets no wiring and no warning, and other label values are ignored.

  Unit-test these cases:
  - a controller on the default network with distinct and with equal `docker_network` and `tunnel_network`;
  - a controller that declares only its own networks;
  - a controller with `network_mode: host`;
  - a controller that also sets `holo.ingress: public`;
  - a controller without `public_domain`;
  - an unknown label value;
  - `uses_tunnel_network()` for a controller-only plan.

  End-to-end test in `crates/holo/tests/cli.rs`: `holo docker up` on a stack whose only labelled service is a controller writes the ingress file and runs `docker network create --label holo.managed=true holo_tunnel`.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): attach tunnel controllers to the tunnel network`

## 3. Controller check after up

- [x] 3.1 In `crates/holo-docker/src/deploy.rs`, make `prepare_host` report whether the plan wired a route as well as whether it uses the tunnel network. After `compose up -d`, and only when routes were wired, run `docker ps --filter label=holo.ingress.controller=tunnel --filter status=running --format {{.ID}}`.
  - When it lists nothing, warn that holo found no running container with the label.
  - When it fails, warn with the error.
  - Never fail `up`.

  Extend the fake `docker` in `crates/holo/tests/cli.rs` with a `ps` case that prints the lines of `$HOLO_TEST_DIR/controllers`, or fails when `$HOLO_TEST_DIR/ps-fails` exists. Update the exact command-sequence assertions of routed `up` tests to include the `ps` call.

  Add end-to-end tests for each case:
  - a route without a controller warns and exits with code 0;
  - a running controller means no warning;
  - a stack without routes runs no `ps`;
  - a stack whose only ingress wiring is a controller runs no `ps`;
  - a failing `ps` warns and exits with code 0.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): warn when tunnel routes have no running controller`

- [x] 3.2 README, "Tunnel ingress" section:
  - describe the `holo.ingress.controller: tunnel` label and the warning, and what the check cannot see (Dockflare down, a wrong token or tunnel ID, an unhealthy tunnel);
  - add the adoption note for a cloudflared set up by hand: add the label to its service, which also attaches it to `tunnel_network`.

  Verify by reading the section against the `service-ingress` delta spec. Commit: `docs(readme): describe the tunnel controller label`

## 4. The Dockflare template

- [x] 4.1 Add `--template <template>` to `holo docker new` in `crates/holo-docker/src/lib.rs`, with a clap `ValueEnum` whose one value is `dockflare`, defined in `scaffold.rs`.
  - `--image` and `--template` form a required group that allows one of them.
  - `--template` conflicts with `--public`, `--private` and `--port`.
  - Pass the image or the template to `scaffold::create`, so the name and collision checks stay shared.

  Add end-to-end tests:
  - no `--image` and no `--template`, whose error names both;
  - `--template` with `--image`;
  - `--template` with each of `--public`, `--private` and `--port 5000`, one at a time, asserting the option names;
  - an unknown template, whose error names `dockflare`.

  Each case exits with code 2 and creates nothing. Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): add a template option to holo docker new`

- [x] 4.2 Add `crates/holo-docker/src/templates/dockflare.yml`, as the `service-management` delta spec and design.md describe, with `__NAME__` as the only placeholder. It holds:
  - the four services, with pinned tags from tasks 1.1 and 1.3, every value quoted, and no named volumes;
  - external mode, run as `${HOLO_UID}:${HOLO_GID}`, the `/app/data` bind mount, and the UI port in long syntax;
  - the `<name>_internal` network with `internal: true`, and `<name>_egress`;
  - the socket proxy with the allow-list, `-allowfrom=<name>`, the watchdog, `read_only`, `cap_drop: [ALL]`, `no-new-privileges` and the read-only socket mount;
  - Dockflare on `<name>_internal` and `<name>_egress` only, with the UI port on `127.0.0.1`;
  - cloudflared's `tunnel --no-autoupdate run` with `TUNNEL_TOKEN` in its environment, and the controller label;
  - `${TUNNEL_TOKEN:?run holo env set TUNNEL_TOKEN}` and `${TUNNEL_ID:?run holo env set TUNNEL_ID}`;
  - header comments in the style of the default template, which name `compose.local.yml` and the setup steps.

  Render it in `scaffold.rs` with `include_str!` and `str::replace`. After creating it, log the next-steps `info` lines from `lib.rs`.

  Unit tests:
  - the four service names for two different names;
  - no `__NAME__` left;
  - no `:latest` or `:stable`;
  - no top-level `volumes`;
  - both `:?` hints present;
  - the token only under `environment`.

  End-to-end tests:
  - `holo docker new core dockflare --template dockflare` creates the file, `holo docker ls` lists `core/dockflare`, and stderr holds the next steps;
  - the name check still applies, for example `--template dockflare` with an existing name.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): add the dockflare template`

- [ ] 4.3 Check the template against a real Compose, read-only. Create a throwaway stack in the scratchpad with a temporary `HOLO_CONFIG`, dummy values for `TUNNEL_TOKEN` and `TUNNEL_ID`, and `holo docker new core dockflare --template dockflare`. Then:
  - Run `holo docker config`. It fails with the `holo env set` hint before the variables are stored, and passes after.
  - Run `docker compose --dry-run down` with the stack's compose files and the variables unset. It fails with the same hint, which proves the `down` part of the requirement. If it does not fail, narrow the requirement.
  - Read `docker compose config --format json` through a filter that prints only each service's networks and the network definitions, never the environment. Confirm that `dockflare` is on `dockflare_internal` and `dockflare_egress` and not on `docker_network`, `dockflare_internal` is internal, the UI port binds `127.0.0.1`, and cloudflared gets `holo_tunnel` from the ingress file.
  - Repeat with `tunnel_network` equal to `docker_network`.

  Run no command that changes containers, images or networks, then delete the stack. Verify by recording the observed results in design.md, and fix the template if any differ. Commit: `docs(openspec): record the compose check of the dockflare template`

- [ ] 4.4 README:
  - change "Adding a service" for `--template`;
  - add a "Dockflare" setup guide with these steps: create a tunnel in the Cloudflare dashboard, `holo env set TUNNEL_TOKEN` and `TUNNEL_ID`, `holo config set public_domain`, `holo docker up`, finish the wizard on port 5000 promptly, and keep a custom Access group in Dockflare;
  - make `${HOLO_DATA_DIR}/<name>` owned by `uid`:`gid` a prerequisite, including for existing and restored directories;
  - reach the wizard through `ssh -L 5000:127.0.0.1:5000 <host>`, and widen the binding only in `compose.local.yml` after setup;
  - state that every command that loads the stack fails until both variables are stored, and give the recovery for `down` after a removed variable: store any value again, then run `down`;
  - warn that a private route with an unknown custom Access group is served without Access, so the group must exist in Dockflare;
  - name the limits: the extra service names skip the cross-stack check, the token is visible to `docker inspect` and to Dockflare through the proxy's inspect calls, and the controller warning only checks for a running labelled container;
  - remove the template from the roadmap's ingress item.

  AGENTS.md: add `templates/` and the controller label to the `holo-docker` layout. Verify by reading both against the delta specs. Commit: `docs(readme): document the dockflare template`

## 5. Integration

- [ ] 5.1 Sync the delta specs into `openspec/specs/service-management/spec.md` and `openspec/specs/service-ingress/spec.md`, and run `openspec validate --all --strict`. Commit: `docs(openspec): sync the dockflare template specs`
- [ ] 5.2 Archive the change with `openspec archive dockflare-template --skip-specs`, in the same branch as the code, and validate again. Commit: `docs(openspec): archive the dockflare template change`
- [ ] 5.3 Run `mise run ci` on the final tree, and fix any failure in the commit it belongs to before pushing.

## Workflow follow-up

- Open the PR from `feat/5-dockflare-template` into `main` with `Refs #5`, not a closing keyword. #5 stays open until the live acceptance passes.
- Live acceptance, for the maintainer on a test host and a disposable test hostname:
  - deploy the stack, finish the wizard through an SSH tunnel, and check that the controller warning goes away;
  - a public route is served;
  - a private route blocks an unauthenticated request, and serves an authenticated one;
  - a private route with an unknown custom Access group: record what Dockflare does, and remove the route;
  - from the Dockflare container, a request for another container's logs or archive through the proxy is refused, and a `POST` is refused;
  - Dockflare's configuration survives `holo docker down` and `up`, under the configured `uid` and `gid`;
  - `holo docker down` after `holo env unset TUNNEL_TOKEN` fails, and the recovery step works.
- After acceptance, record the results on #5 and close it.
