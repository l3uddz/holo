# Proposal

## Why

The built-in templates declare private networks for a controller and its helpers: `<name>_internal` (dockflare, caddy, autoheal) and `<name>_egress` (dockflare). Compose puts the project name in front of them, and the project name is the stack's folder name. So the same service gets different network names depending on its stack. On the test host they became `base_dockflare_internal` after the core stack moved from `~/stacks/holo` to `~/holo/base` (#16). The maintainer wants them to keep the `holo_` prefix they had before, whatever the stack is called.

This change delivers GitHub issue #78.

## What Changes

- Each template network gets an explicit Docker name with a fixed `holo_` prefix: `holo_<name>_internal`, and for Dockflare also `holo_<name>_egress`. With the default service names these are `holo_dockflare_internal`, `holo_dockflare_egress`, `holo_caddy_internal` and `holo_autoheal_internal`.
- The network keys inside the templates stay `<name>_internal` and `<name>_egress`. Compose files, overrides and holo's routing logic refer to these keys, so none of them changes.
- The template versions rise: Dockflare 5 → 6, Caddy 3 → 4, autoheal 2 → 3. `holo update` rewrites existing services, and the next `holo docker up` moves their containers to the new networks.
- Compose does not remove the old project-prefixed networks after the rename. The README tells the user to remove them once with `docker network rm`. holo does not clean them up.

No command, option or preference changes.

### Non-goals

- The shared networks (`docker_network`, `tunnel_network`, `direct_network`). They already have fixed names from preferences, and they are how services in other stacks reach the controllers in the core stack. They do not change.
- Networks in a user's own compose files.
- Removing networks that a stack no longer declares, in `holo docker up` or elsewhere.
- Several Dockflare or Caddy services on one host. The maintainer does not expect that.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: the Dockflare, Caddy and autoheal templates name their private networks `holo_<name>_internal` and `holo_<name>_egress`.

## Impact

- `crates/holo-docker/src/templates/dockflare.yml`, `caddy.yml`, `autoheal.yml`, and `scaffold.rs`: the versions and the pinned hashes in `template_versions_match_their_text`, plus the tests that check the network sections.
- README: the template sections get a short note on updating to the new versions.
- Existing stacks keep deploying, with one visible change. After `holo update` and `holo docker up`, the controller and its helpers are recreated on the new networks, which is a short outage of those containers, and the old networks stay until the user removes them. Data in `data_dir`, `compose.local.yml` overrides, container names and the shared networks stay the same. Services in other stacks keep reaching the controllers through the shared networks.
