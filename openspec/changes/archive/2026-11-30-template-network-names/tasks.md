# Tasks

## 1. Template network names

- [x] 1.1 Add `name: "holo_<key>"` to every network in `dockflare.yml`, `caddy.yml` and `autoheal.yml`, keeping the keys. Raise the versions (Dockflare 6, Caddy 4, autoheal 3) and the hashes in `template_versions_match_their_text`. Update the scaffold tests that check the network sections, so that they also check each `name:`. Run a real `docker compose config` on a rendered template in a scratch stack with a unique name, and check the resolved network names. Verify with `cargo test -p holo-docker`. Commit: `feat(templates): name template networks with a holo_ prefix`.
- [x] 1.2 Add a short note to the README's template sections: the new versions name their networks `holo_<name>_internal`/`_egress`, and after `holo update` and `holo docker up`, remove the old `<stack>_<name>_internal`/`_egress` networks with `docker network rm`. Same commit as 1.1.

## 2. Integration

- [x] 2.1 Run `openspec validate --all --strict` and `mise run ci`, and fix every finding.

## Workflow follow-up

- Sync the delta spec into `openspec/specs/` and archive the change in the same PR before review.
- PR from `feat/78-template-network-names` into `main` with `Closes #78`. After CI passes, merge, release, and run the server check:
  - `holo update` (expect the three templates rewritten).
  - `holo docker config --stack base`, then `holo docker up --stack base`.
  - All 7 containers healthy, the tunnel connected, and the routes answering.
  - Docker has `holo_dockflare_internal`, `holo_dockflare_egress` and `holo_autoheal_internal`.
  - The old `base_*` networks are unused; then remove them with `docker network rm`.
