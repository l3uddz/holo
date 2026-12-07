# Proposal: attach controllers live and label stack networks for Compose

## Why

Since per-stack networks (#496), `holo docker up` of a stack with a controller (cloudflared or Caddy) writes every registered stack's tunnel or direct network into that stack's `.compose.auto.ingress.yml`. A new routed stack therefore changes the controller's Compose configuration, and the next `up` of the controller's stack recreates the controller. Every route of that kind drops for a few seconds. Both hosts saw this during the 0.22.0 rollout.

Docker Compose 5.8.1 recreates a container when its configuration hash changes, and its network check only asks whether the container is on every network its configuration lists. A container on extra networks is not recreated. So holo can keep controllers out of the generated file and attach them with `docker network connect` only.

The networks holo creates for a stack also carry only holo's own labels. Tools that group networks by Docker Compose's `com.docker.compose.project` label show them without a stack, while the template networks that Compose creates show theirs.

This change delivers issue #499.

## What Changes

- `.compose.auto.ingress.yml` never lists networks for a controller. It declares only the stack's own ingress networks for its routed services.
- `holo docker up` attaches controllers with `docker network connect`:
  - before `docker compose up -d`, to this stack's own ingress networks, and, for each controller kind this stack declares, to every registered stack's existing managed ingress network of that kind;
  - after `docker compose up -d`, again for the controller kinds this stack declares, so a controller that Compose created or recreated joins them too.
- Controller discovery runs only on `up`. A failed discovery fails `up` before `docker compose pull`. `holo docker config` no longer lists controller networks.
- The stack default network and the stack's own ingress networks that holo creates also get `--label com.docker.compose.project=<project>`, with the project name from the resolved configuration. When `up` skips the host checks and has no project name, holo leaves the label out. Link networks get none, because they span stacks.

## Capabilities

### Modified Capabilities

- `service-ingress`: the generated ingress file and the controller labels.
- `stack-deployment`: validation, network creation, and attaching controllers on `up`.

## Impact

- `crates/holo-docker/src/ingress.rs`, `crates/holo-docker/src/deploy.rs`, `crates/holo-docker/src/compose.rs`.
- Tests in `crates/holo-docker/src/ingress.rs`, `crates/holo/tests/cli.rs` and `crates/holo/tests/docker_real.rs`.
- Docs: `docs/networks.md`, `docs/routes.md` and the `routes` agent topic where they describe how controllers join networks.
- On a host from 0.22.0, the next `up` of the controller stack drops the controller networks from its generated file, so Compose recreates the controller once, and holo attaches it again after `up -d`. Existing networks keep their labels: Docker cannot add a label to a network.

## Non-goals

- Labelling link networks, or relabelling existing networks.
- Removing the empty `<docker_network>_infra` network.
