# Tasks

## 1. Preferences

- [x] 1.1 Add `tunnel_network` (default `holo_tunnel`, validated like `docker_network`), `dockflare_public_group` (default `public-default-bypass`), and `dockflare_private_group` (default `authenticated-default`) to `crates/holo-config/src/key.rs`, with descriptions. Extend the key tests for names, defaults and validation. Update the end-to-end checks of exported variables and of the `holo config` list in `crates/holo/tests/cli.rs`. Add the three rows to the README preference table. Verify with `cargo test -p holo-config` and `cargo test -p holo --test cli`. Commit: `feat(config): add the tunnel network and Dockflare group preferences`

## 2. Routing rules

- [x] 2.1 Add `crates/holo-docker/src/ingress.rs`. It plans routes from the resolved configuration JSON and the settings (`public_domain`, `lan_ip`, `tunnel_network`, both groups), renders `compose.auto.ingress.yml` with every name and value quoted and `$` escaped, and writes or removes the file atomically. Keep each function's cognitive complexity below 10. Unit-test each rule in the `service-ingress` spec:
  - public and private routes, targeting the resolved `hostname` when the service sets one and the service name otherwise;
  - `none`;
  - unknown values;
  - missing and invalid ports;
  - names that are not hostname labels;
  - own `dockflare.*` labels;
  - own networks without `default`;
  - host mode with and without `lan_ip`;
  - other network modes;
  - an unset `public_domain`, with and without own labels;
  - the check order from the `service-ingress` spec;
  - `tunnel_network` equal to `docker_network`;
  - planning the same input twice gives identical output.

  Verify with `cargo test -p holo-docker`. Commit: `feat(docker): plan tunnel routes from holo.ingress labels`

## 3. Wire routes into the commands

- [x] 3.1 In `deploy.rs`:
  - Remove the old ingress file in `generate()`.
  - Write the file from the resolved configuration in `prepare_host` (`up`) and `config`.
  - Run `config --quiet` again in `config` when a route was wired.
  - In `up`, create `tunnel_network` from the same `docker network ls` output when a route needs it.
  - Log each route as the design describes.

  In `compose::command`, append `-f compose.auto.ingress.yml` when the file exists. Add end-to-end tests in `crates/holo/tests/cli.rs`, with a new fake `docker` in `BINS` whose `config --format json` returns services with `holo.ingress`. The tests cover:
  - the generated file;
  - the `up` and `config` command sequences from the `stack-deployment` spec;
  - network creation only when the file declares the tunnel network, including a stack whose only ingress service sets its own `dockflare.*` labels;
  - `tunnel_network` equal to `docker_network`;
  - that a second run gives the same file, and that its first `docker` command carries no `-f compose.auto.ingress.yml`;
  - that `down` removes the file.

  Check that every existing `docker.log` assertion passes unchanged. Verify with `cargo test -p holo --test cli`. Also run a real `docker compose config --quiet` in a temporary stack with a generated ingress file and the tunnel network declared external, including a service with only its own networks. Run no `docker` command that changes containers, images, or networks. Commit: `feat(docker): write compose.auto.ingress.yml on up and config`

## 4. New services with ingress

- [x] 4.1 In `scaffold.rs`, accept only lowercase DNS labels as names in `holo docker new` (1 to 63 characters, letters, digits and inner `-`), and change the template to `hostname: <name>.internal`. Update the name help in `lib.rs`, the unit tests (`web_ui`, `web-`, `-web` and a 64-character name are refused), an end-to-end test for the refusal, and the README section on `holo docker new`, which states the name rule. Verify with `cargo test -p holo-docker`. Commit: `feat(docker): give new services an .internal hostname`
- [x] 4.2 Add `--public`, `--private`, and `--port <port>` to `holo docker new` in `crates/holo-docker/src/lib.rs` (one group, each requiring the other side), and render the quoted `holo.ingress` and `holo.port` labels with a short comment in `scaffold.rs` only when they are given. Unit-test:
  - the rendered labels;
  - the unchanged template without options;

  Add end-to-end tests for the option errors. Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): add ingress options to holo docker new`

- [ ] 4.3 Check service names across registered stacks:
  - **`holo docker new`:** refuse a name whose directory exists in another registered stack, in `scaffold.rs` and `lib.rs`.
  - **`up` and `config`:** warn about each duplicate and continue (`deploy.rs`).
  - **Ingress planning:** give a duplicate name no route (`ingress.rs`).
  - **Reading the registry:** skip a registered stack that cannot be read, with a `debug` line, and exclude the current stack by its canonical path.

  Add unit tests and end-to-end tests in `crates/holo/tests/cli.rs` with two registered stacks. Check that no `docker` command is added. Update the README on unique names. Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): keep service names unique across stacks`

## 5. Documentation

- [ ] 5.1 Update README.md:
  - a "Tunnel ingress" section covering the labels, the route rules, the tunnel network, host mode, own Dockflare labels, the skip cases, and turning a route off with `compose.local.yml`;
  - `compose.auto.ingress.yml` under generated files;
  - the `holo docker new` options;
  - the roadmap entry, which moves to the agreed model: Dockflare setup (#5) and direct routes through Caddy (#6).

  Use only documentation values such as `example.com` and `192.0.2.10`. Verify with `mise run check`. Commit: `docs(readme): describe tunnel ingress`
- [ ] 5.2 Update the ingress paragraph of the project context in `openspec/config.yaml` to the agreed model:
  - `public` and `private` routes go through the Cloudflare tunnel (Dockflare) with different Access groups;
  - `direct` routes go through Caddy;
  - Cloudflare is the DNS provider;
  - neither ingress is required.

  Verify with `openspec validate --all --strict`. Commit: `docs(openspec): describe the agreed ingress model`
- [ ] 5.3 Add `ingress.rs` to the module list in AGENTS.md. Verify with `mise run check`. Commit: `docs(agents): add the ingress module to the layout`

## 6. Specs and checks

- [ ] 6.1 Sync the delta specs into `openspec/specs/`:
  - the new `service-ingress`;
  - `host-preferences`;
  - `compose-generation`;
  - `stack-deployment`;
  - `service-management`.

  Add `service-ingress` to the capability list in AGENTS.md. Verify with `openspec validate --all --strict`. Commit: `docs(openspec): sync the service ingress specs`
- [ ] 6.2 Run `mise run ci` and verify that it passes. No commit.

## Workflow follow-up

- Push `feat/4-service-ingress` and open a pull request into `main` that closes #4. A human reviews and merges it.
- Archive the change once the maintainer agrees, and check `openspec validate --all --strict` again.
