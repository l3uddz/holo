## ADDED Requirements

### Requirement: Direct network

When the ingress file declares `direct_network`, `up` SHALL look for a network whose name is exactly that, in the same `docker network ls --format {{.Name}}` output that it reads for `docker_network`, and create it when it is missing with `docker network create --label holo.managed=true <name>`, after the tunnel network. holo SHALL create a name only once when two preferences share it. `down` SHALL keep the network. When the file declares no direct network, holo SHALL never create it.

#### Scenario: First direct deploy

- **GIVEN** the network `holo` exists, `holo_direct` does not, and one service gets a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker network ls --format {{.Name}}` once and then `docker network create --label holo.managed=true holo_direct`, before `docker compose pull`

#### Scenario: Shared name

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`, it does not exist, and the stack has a public and a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker network create --label holo.managed=true holo_edge` once

#### Scenario: Stack without direct routes

- **GIVEN** no service joins the direct network
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker network create` for `holo_direct`

## MODIFIED Requirements

### Requirement: Service names across stacks

Before `up` and `config` run Compose, holo SHALL compare the names of this stack's service directories with those of every other registered stack. For each name found in both, it SHALL warn, naming the service and the other stack, that stacks share `docker_network`, `tunnel_network`, and `direct_network`, so the name should be unique. The command SHALL continue. A registered stack that cannot be read SHALL be skipped with a `debug` line.

#### Scenario: Duplicate name

- **GIVEN** this stack has `app/web` and the registered stack `media` has `app/web`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that `web` also exists in the stack `media`, and deploys the stack
