## MODIFIED Requirements

### Requirement: Generated ingress file

When holo adds labels or networks to any service, it SHALL write `.compose.auto.ingress.yml` after the header. For stack `<stack>`, it SHALL declare `<tunnel_network>_<stack>` under `holo_tunnel` and `<direct_network>_<stack>` under `holo_direct` when joined. It SHALL list no network and no label for a controller. Values SHALL be quoted with `$` as `$$`. Otherwise holo SHALL write no file.

#### Scenario: One public service

- **GIVEN** `public_domain` is `example.com`, the defaults for `docker_network`, `tunnel_network`, and `dockflare_public_group`, and the service `web` in registered stack `apps` with `holo.ingress: public` and `holo.port: "8080"` on the default network
- **WHEN** holo writes the ingress file
- **THEN** the file holds, after the header:

  ```yaml
  networks:
    holo_tunnel:
      name: "holo_tunnel_apps"
      external: true
  services:
    "web":
      networks:
        default: {}
        holo_tunnel: {}
      labels:
        dockflare.enable: "true"
        dockflare.hostname: "web.example.com"
        dockflare.service: "http://web:8080"
        dockflare.access.groups: "public-default-bypass"
        holo.ingress.hostname: "web.example.com"
  ```

#### Scenario: Private service

- **GIVEN** `dockflare_private_group` is `authenticated-sso` and the service `admin` in stack `apps` with `holo.ingress: private` and `holo.port: "9000"`
- **WHEN** holo writes the ingress file
- **THEN** `admin` gets `dockflare.access.groups: "authenticated-sso"` and `dockflare.hostname: "admin.example.com"` and joins `holo_tunnel_apps`

### Requirement: Tunnel controller label

A container with `holo.ingress.controller: tunnel` SHALL get no entry in `.compose.auto.ingress.yml`, no route labels, and no route warnings, whatever its other labels and whether its stack wires tunnel routes. `holo docker up` SHALL attach it to per-stack tunnel networks with `docker network connect` instead (see stack-deployment). A controller with any `network_mode` SHALL be ignored silently. Other controller values SHALL be ignored.

#### Scenario: Stack with only the controller

- **GIVEN** registered stack `apps` has existing managed tunnel network `holo_tunnel_apps`, and `infra`'s only labelled service is `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** holo plans `infra`
- **THEN** holo writes no `.compose.auto.ingress.yml` for `infra`

#### Scenario: Controller and routed service in the same stack

- **GIVEN** `infra` has `cloudflared` (`holo.ingress.controller: tunnel`) and `tool` (`holo.ingress: private`, `holo.port: "8080"`)
- **WHEN** holo writes `infra/.compose.auto.ingress.yml`
- **THEN** `holo_tunnel_infra` is declared under key `holo_tunnel`, `tool` joins `default` and `holo_tunnel`, and the file names no `cloudflared` service

#### Scenario: Fresh infra stack before any routed stack deploys

- **GIVEN** no managed tunnel network exists yet, and `infra` has only `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo writes no `.compose.auto.ingress.yml` for `infra`, creates no tunnel network, and runs no `docker network connect`

#### Scenario: Controller on the host network

- **GIVEN** `cloudflared` has `network_mode: host` and `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets no entry, and holo warns about nothing for it

#### Scenario: Controller that also asks for a route

- **GIVEN** `cloudflared` has `holo.ingress.controller: tunnel` and `holo.ingress: public`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets no entry, and holo logs no route and no warning for it

#### Scenario: Controller on a host without a domain

- **GIVEN** `public_domain` is unset and `cloudflared` has `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** holo logs nothing about `public_domain` for `cloudflared`

### Requirement: Direct controller label

A container with `holo.ingress.controller: direct` SHALL be treated like a tunnel controller: no entry in `.compose.auto.ingress.yml`, no route labels, and attachment to per-stack direct networks only through `docker network connect` on `holo docker up`.

#### Scenario: Stack with only Caddy

- **GIVEN** registered stack `media` has existing managed direct network `holo_direct_media`, and `infra`'s only labelled service is `caddy` with `holo.ingress.controller: direct`
- **WHEN** holo plans `infra`
- **THEN** holo writes no `.compose.auto.ingress.yml` for `infra`

#### Scenario: Direct controller that asks for a tunnel route

- **GIVEN** `caddy` has `holo.ingress.controller: direct` and `holo.ingress: public`
- **WHEN** holo writes the ingress file
- **THEN** `caddy` gets no entry and no route labels
