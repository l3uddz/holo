## MODIFIED Requirements

### Requirement: Ingress intent labels

A service SHALL ask for a route with the label `holo.ingress` set to `public` or `private`, and give its container port with `holo.port`, a decimal number from 1 to 65535. `none` SHALL mean no route and SHALL be silent. holo SHALL read both labels from the resolved configuration, after the stack-root file, the service file, and its local override are merged.

#### Scenario: Public service

- **GIVEN** `public_domain` is `example.com` and the service `web` has the labels `holo.ingress: public` and `holo.port: "8080"`
- **WHEN** the user runs `holo docker config`
- **THEN** holo wires a public tunnel route for `web`

#### Scenario: Route turned off on one host

- **GIVEN** `app/web/compose.yml` sets `holo.ingress: public`, and `app/web/compose.local.yml` sets `holo.ingress: none`
- **WHEN** the user runs `holo docker up`
- **THEN** holo wires no route for `web` and logs no warning for it

#### Scenario: Service without intent

- **GIVEN** no service sets `holo.ingress` or `holo.ingress.controller`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes no `compose.auto.ingress.yml`, and runs the same `docker` commands as without this feature

### Requirement: Tunnel network attachment

holo SHALL attach each service that asks for `public` or `private`, and each tunnel controller, to `tunnel_network` under the key `holo_tunnel`. It SHALL keep the service on the default network when the resolved service already uses it, and SHALL NOT add the default network to a service that declares only its own networks. When `tunnel_network` equals `docker_network`, the tunnel network is the `default` key. A service with any `network_mode` SHALL get no extra network.

#### Scenario: Service with its own networks

- **GIVEN** the service `web` with `holo.ingress: public` that declares only the network `backend`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets only `holo_tunnel: {}` under `networks`, and keeps `backend`

#### Scenario: Tunnel on the stack's own network

- **GIVEN** `docker_network` and `tunnel_network` are both `cloudflared`, and the service `web` with `holo.ingress: public` on the default network
- **WHEN** holo writes the ingress file
- **THEN** the file declares no `holo_tunnel` network and gives `web` no `networks` entry, only its labels
- **AND** a service with `holo.ingress: public` that declares only `backend` gets `default: {}` under `networks`

#### Scenario: Tunnel controller

- **GIVEN** the defaults for `docker_network` and `tunnel_network`, and the service `cloudflared` on the default network with the label `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets `default: {}` and `holo_tunnel: {}` under `networks`, and no labels

## ADDED Requirements

### Requirement: Tunnel controller label

A container that serves tunnel routes, such as cloudflared, SHALL be marked with the label `holo.ingress.controller` set to `tunnel`. holo SHALL attach such a service to the tunnel network without `public_domain`, `holo.port`, or a hostname-label name, and SHALL write no route labels for it. Such a service SHALL get no route and no route warning, whatever its other labels. A service with `network_mode` SHALL get nothing and no warning. Any other value SHALL be ignored.

#### Scenario: Stack with only the controller

- **GIVEN** `holo_tunnel` does not exist, and the stack's only service with ingress labels is `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes `compose.auto.ingress.yml` that attaches `cloudflared` to `holo_tunnel`
- **AND** holo runs `docker network create --label holo.managed=true holo_tunnel`

#### Scenario: Controller that also asks for a route

- **GIVEN** the service `cloudflared` with `holo.ingress.controller: tunnel` and `holo.ingress: public`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets the tunnel network, no `dockflare.*` or `holo.ingress.hostname` label, and holo logs no route for it

#### Scenario: Controller on a host without a domain

- **GIVEN** `public_domain` is unset and the service `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets the tunnel network, and holo logs nothing about `public_domain` for it

#### Scenario: Controller on the host network

- **GIVEN** the service `cloudflared` with `network_mode: host` and `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets no entry, and holo warns about nothing for it

### Requirement: Controller check after up

When `holo docker up` wired at least one tunnel route, holo SHALL, after the containers start, run `docker ps --filter label=holo.ingress.controller=tunnel --filter status=running --format {{.ID}}`. When it lists nothing, holo SHALL warn that it found no running container with the label `holo.ingress.controller=tunnel`, which serves tunnel routes. When `docker ps` fails, holo SHALL warn. Neither case SHALL fail the command.

#### Scenario: Routes without a controller

- **GIVEN** the service `web` gets a public route, and no running container has the controller label
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it found no running container with the label `holo.ingress.controller=tunnel`, and the command exits with code 0

#### Scenario: Controller in another stack

- **GIVEN** the service `web` gets a public route, and a running container of another stack has the controller label
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs no controller warning

#### Scenario: Stack without routes

- **GIVEN** no service gets a tunnel route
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
