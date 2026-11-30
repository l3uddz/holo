# Design

## Context

See proposal.md for the motivation. Compose names a network that is not external `<project>_<key>`, unless the network sets `name:`. With `name:` set, Compose still labels the network with the project, creates it on `up` and removes it on `down`. The templates use `__NAME__` for the service name, which `Template::render` replaces.

## Goals / Non-Goals

**Goals:** stable Docker names for template networks; no change for overrides, routing, or the shared networks.

**Non-Goals:** cleaning up the old networks in holo (the maintainer chose a one-time manual removal).

## Decisions

### Explicit `name:` with a fixed `holo_` prefix (holo-docker `templates/`)

Each network in `dockflare.yml`, `caddy.yml` and `autoheal.yml` gets `name: "holo___NAME___internal"` (or `_egress`). The `__NAME__` placeholder is replaced as before, giving `holo_dockflare_internal`. The key stays `"__NAME___internal"`.

*Alternative:* take the prefix from `${HOLO_DOCKER_NETWORK}`. This was rejected by the maintainer in favour of a fixed prefix: simpler, and the same on every host.

*Alternative:* drop the service name and use fixed names such as `holo_dockflare_internal`. This was rejected because container names already follow the service name, and the default names give the same result.

### Template versions (holo-docker `scaffold.rs`)

Dockflare 5 → 6, Caddy 3 → 4, autoheal 2 → 3, with new hashes in `template_versions_match_their_text`. The images and healthchecks do not change, so the image rechecks that AGENTS.md asks for on an image change do not apply. The new versions keep `data_dir`, overrides and container names, so existing services keep working.

### Old networks

After `holo update` and `holo docker up`, Compose recreates the containers on the new networks and leaves the old `<project>_<key>` networks unused. The README note says to remove them with `docker network rm`. On the maintainer's server this is done during the server check.

### Secrets

No secret is involved.

## Risks / Trade-offs

- [`up` after the update recreates the controller and its helpers, so Dockflare, cloudflared or Caddy are down for a few seconds.] → This is the same as any template update. The README note says so.
- [A network named `holo_<name>_internal` might already exist from a stack that was once called `holo`.] → `holo docker down` of that project removes it. On the test host the old `holo_*` networks were removed when the stack moved.
