# Spec Delta

## ADDED Requirements

### Requirement: Validate the ingress file

When `holo docker config` writes `compose.auto.ingress.yml` from the resolved configuration, it SHALL run `docker compose … config --quiet` once more with that file, before it logs `configuration is valid`.

#### Scenario: Stack with a tunnel route

- **GIVEN** a stack where one service asks for a public route and `public_domain` is set
- **WHEN** the user runs `holo docker config`
- **THEN** holo runs, in this order:
  1. `docker compose -f compose.auto.yml --profile * config --services`
  2. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --quiet`
  3. `docker compose -f compose.auto.yml -f compose.auto.labels.yml config --format json`
  4. `docker compose -f compose.auto.yml -f compose.auto.labels.yml -f compose.auto.ingress.yml config --quiet`

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that stacks share `docker_network` and `tunnel_network`, so the name should be unique. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** this stack has `app/web` and the registered stack `media` has `app/web`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys the stack

### Requirement: Tunnel routes on up

`holo docker up` SHALL write the ingress file from the resolved configuration that it reads to prepare the host, before it checks the networks. When that configuration cannot be read, holo SHALL deploy without routes, as with the other host checks. When holo wrote the ingress file, `up` SHALL run every later Compose command with it.

#### Scenario: Deploy with a route

- **GIVEN** a stack where one service asks for a public route, `public_domain` is set, and the networks `holo` and `holo_tunnel` exist
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker compose -f compose.auto.yml -f compose.auto.labels.yml -f compose.auto.ingress.yml pull` and then `up -d --remove-orphans` with the same files

### Requirement: Tunnel network

When the ingress file declares `tunnel_network`, `up` SHALL look for a network whose name is exactly that, in the same `docker network ls --format {{.Name}}` output that it reads for `docker_network`. When it is missing, holo SHALL create it with `docker network create --label holo.managed=true <name>`. `down` SHALL keep it. When the file declares no tunnel network, holo SHALL never create it.

#### Scenario: First routed deploy

- **GIVEN** the network `holo` exists, `holo_tunnel` does not, and one service gets a route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --label holo.managed=true holo_tunnel`

#### Scenario: Stack without routes

- **GIVEN** no service joins the tunnel network
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker network create` for `holo_tunnel`
