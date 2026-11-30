# Spec Delta

## ADDED Requirements

### Requirement: Docker names of template networks

Every network that a built-in template declares SHALL have the Docker name `holo_` followed by its key, such as `holo_dockflare_internal` for the key `dockflare_internal`, whatever the stack's folder or Compose project is called. The keys SHALL stay `<name>_internal` and `<name>_egress`, so overrides and the networks of services keep working. The shared networks SHALL keep the names of their preferences.

#### Scenario: Dockflare in a stack named base

- **GIVEN** the stack folder `base` with `core/dockflare` and `core/autoheal` from their templates
- **WHEN** the user runs `holo docker up`
- **THEN** Docker has the networks `holo_dockflare_internal`, `holo_dockflare_egress` and `holo_autoheal_internal`, and none named `base_dockflare_internal`, `base_dockflare_egress` or `base_autoheal_internal`

#### Scenario: A service in another stack is routed

- **GIVEN** the core stack runs Dockflare, and the stack `media` has `app/plex` with a public route
- **WHEN** the user runs `holo docker up --stack media`
- **THEN** `plex` joins `docker_network` and `tunnel_network` as before, and no network of Dockflare's template
