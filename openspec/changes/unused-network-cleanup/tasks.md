# Tasks

## 1. Remove unused networks (`feat(docker): remove unused link and stack networks`)

- [ ] 1.1 Add `crates/holo-docker/src/cleanup.rs` with the pure `candidates` and `unused` functions and `remove_unused`, as design.md describes, with unit tests: each name rule, a wrong prefix, a registered and a disabled stack, an unknown `holo.ingress.network` value, a stopped container's network, and an empty listing.
- [ ] 1.2 Call `remove_unused` once from `deploy_and_offer` in `lib.rs`, after `each` succeeds, for `up` and `down`, and update the doc comment of `Deployment::down`.
- [ ] 1.3 Teach the fake `docker` scripts in `crates/holo/tests/cli.rs`, `images.rs` and `dns.rs` the labelled listing, `ps -a --format {{.Networks}}` and `network rm`, and update the pinned `docker.log` sequences.
- [ ] 1.4 Add end-to-end tests in `cli.rs`: an unused link network is removed after `up` and after `down`; a link network with a stopped container stays; the networks of an unregistered stack are removed and a registered stack's network stays; a failed `network rm` warns and `up` succeeds; a failed stack runs no sweep.
- [ ] 1.5 Add a test in `crates/holo/tests/docker_real.rs`: a link network stays while a stopped container is on it, and goes away after the last stack that uses it is down.

## 2. Docs (`docs(docker): describe the removal of unused networks`)

- [ ] 2.1 Update `docs/networks.md` (turning a link off, removed stacks, the address pool advice), `docs/deploy.md`, and `crates/holo-agent/topics/networks.md`.
- [ ] 2.2 Check the README for statements about network removal, and add `cleanup.rs` to the `holo-docker` layout in `AGENTS.md`.

## 3. Finish

- [ ] 3.1 Sync the delta spec into `openspec/specs/stack-deployment/spec.md`, archive the change, and run `openspec validate --all --strict`.
- [ ] 3.2 Run `mise run ci`.
