# Spec Delta

## MODIFIED Requirements

### Requirement: Controller check after up

When `holo docker up` wired at least one tunnel route, holo SHALL, after the containers start, run `docker ps --filter label=holo.ingress.controller=tunnel --filter status=running --format {{.ID}}`. When it lists nothing, holo SHALL warn that it found no running container with the label `holo.ingress.controller=tunnel`, which serves tunnel routes. When `docker ps` fails, holo SHALL warn. Neither case SHALL fail the command.

#### Scenario: Routes without a controller

- **GIVEN** the service `web` gets a public route, and no running container has the controller label
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it found no running container with the label `holo.ingress.controller=tunnel`, and the command exits with code 0

#### Scenario: Controller in another stack

- **GIVEN** the service `web` of the stack `home` gets a public route, and a running container of another stack has the controller label
- **WHEN** the user runs `holo docker up home`
- **THEN** holo logs no controller warning

#### Scenario: Stack without routes

- **GIVEN** no service gets a tunnel route or a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker ps`

#### Scenario: Stack with only the controller

- **GIVEN** the only labelled service is `cloudflared` with `holo.ingress.controller: tunnel`, and no service gets a route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs no `docker ps`

#### Scenario: Cloudflared set up by hand

- **GIVEN** a running cloudflared container without the controller label, and the service `web` gets a public route
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it found no running container with the label `holo.ingress.controller=tunnel`
- **AND** after the user adds the label to that cloudflared service and redeploys it, holo logs no warning

#### Scenario: Docker cannot list containers

- **GIVEN** the service `web` gets a public route, and `docker ps` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it could not check for a tunnel controller, and the command exits with code 0
