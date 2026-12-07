## MODIFIED Requirements

### Requirement: Generated ingress file

When holo adds labels or networks to any service, it SHALL write `.compose.auto.ingress.yml` after the header. For stack `<stack>`, it SHALL declare `<tunnel_network>_<stack>` under `holo_tunnel` and `<direct_network>_<stack>` under `holo_direct` when joined, plus each discovered registered-stack ingress network on a controller stack (deduplicated by Docker name). Values SHALL be quoted with `$` as `$$`. Otherwise holo SHALL write no file.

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

### Requirement: Tunnel network attachment

For stack `<stack>`, holo SHALL attach each service asking for `public` or `private` to `<tunnel_network>_<stack>` under key `holo_tunnel`. It SHALL keep `default` when the resolved service already uses it, and SHALL NOT add `default` to a service declaring only its own networks. A service with any `network_mode` SHALL get no extra network.

#### Scenario: Service with its own networks

- **GIVEN** the service `web` in stack `apps` with `holo.ingress: public` that declares only the network `backend`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets only `holo_tunnel: {}` under `networks` (pointing to `holo_tunnel_apps`), and keeps `backend`

#### Scenario: Tunnel on the stack's own network

- **GIVEN** `docker_network` and `tunnel_network` are both `cloudflared`
- **WHEN** the user runs `holo docker config apps` or `holo docker up apps`
- **THEN** holo refuses the stack because `docker_network`, `tunnel_network`, and `direct_network` must be distinct

#### Scenario: Tunnel controller

- **GIVEN** the defaults for `docker_network` and `tunnel_network`, an existing managed tunnel network `holo_tunnel_apps`, and `cloudflared` in `infra` on `dockflare_egress` with `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets `holo_tunnel_apps: {}` under `networks`, and no labels

### Requirement: Direct route labels

For a direct route of a service on a Docker network in stack `<stack>`, holo SHALL write `holo.caddy` set to `<service>.<public_domain>`, `holo.caddy.reverse_proxy` set to `{{upstreams <port>}}`, `holo.ingress.hostname` set to the hostname, and (unless the service already sets `caddy_ingress_network`) `caddy_ingress_network` set to `<direct_network>_<stack>`.

#### Scenario: One direct service

- **GIVEN** `public_domain` is `example.com`, the defaults for `docker_network` and `direct_network`, and the service `media` in registered stack `apps` with `holo.ingress: direct` and `holo.port: "32400"` on the default network
- **WHEN** holo writes the ingress file
- **THEN** the file holds, after the header:

  ```yaml
  networks:
    holo_direct:
      name: "holo_direct_apps"
      external: true
  services:
    "media":
      networks:
        default: {}
        holo_direct: {}
      labels:
        holo.caddy: "media.example.com"
        holo.caddy.reverse_proxy: "{{upstreams 32400}}"
        caddy_ingress_network: "holo_direct_apps"
        holo.ingress.hostname: "media.example.com"
  ```

### Requirement: Both kinds in one stack

When stack `<stack>` has tunnel and direct routes, holo SHALL declare `holo_tunnel` (`<tunnel_network>_<stack>`) before `holo_direct` (`<direct_network>_<stack>`). `docker_network`, `tunnel_network`, and `direct_network` SHALL be pairwise distinct; equal prefixes SHALL be refused before writing `.compose.auto.ingress.yml`.

#### Scenario: Public and direct services

- **GIVEN** stack `apps` with `web` (`holo.ingress: public`) and `media` (`holo.ingress: direct`), both with a port and on the default network
- **WHEN** holo writes the ingress file
- **THEN** its `networks` section declares `holo_tunnel` (`holo_tunnel_apps`), then `holo_direct` (`holo_direct_apps`), and `web` joins `holo_tunnel` while `media` joins `holo_direct`

#### Scenario: One network for both kinds

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`
- **WHEN** the user runs `holo docker config apps` or `holo docker up apps`
- **THEN** holo refuses the stack because `tunnel_network` and `direct_network` must be distinct

#### Scenario: One network for everything

- **GIVEN** `docker_network`, `tunnel_network`, and `direct_network` are all `holo`
- **WHEN** the user runs `holo docker config apps` or `holo docker up apps`
- **THEN** holo refuses the stack because the network prefixes must be distinct

### Requirement: Direct network attachment

For stack `<stack>`, holo SHALL attach each service asking for `direct` to `<direct_network>_<stack>` under key `holo_direct`. The rules for keeping `default` and for `network_mode` SHALL be those of the tunnel network.

#### Scenario: Direct network on the stack's own network

- **GIVEN** `docker_network` and `direct_network` are both `holo`
- **WHEN** the user runs `holo docker config apps` or `holo docker up apps`
- **THEN** holo refuses the stack because `docker_network` and `direct_network` must be distinct

### Requirement: Own Caddy labels win

When a service in stack `<stack>` asking for `direct` already has `holo.caddy`, `holo.caddy_<n>`, or either followed by `.`, holo SHALL attach it to `<direct_network>_<stack>`, write `caddy_ingress_network: "<direct_network>_<stack>"` when not in host mode and not already set, and write no `holo.caddy*` or `holo.ingress.hostname` label. Such a service SHALL need no `holo.port`, hostname-label name, or `public_domain`. `holo.caddy*` labels SHALL not count for tunnel routes.

#### Scenario: Site set by the service

- **GIVEN** `media` in stack `apps` with `holo.ingress: direct` and its own labels `holo.caddy: media.example.org` and `holo.caddy.reverse_proxy: "{{upstreams 32400}}"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `holo_direct` (`holo_direct_apps`) and `caddy_ingress_network: "holo_direct_apps"`, and no `holo.caddy*` or `holo.ingress.hostname` label from holo

#### Scenario: Own Caddy labels with explicit caddy_ingress_network

- **GIVEN** `media` in stack `apps` with `holo.ingress: direct`, `holo.caddy: media.example.org`, and `caddy_ingress_network: custom`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `holo_direct` and no `caddy_ingress_network` label from holo

#### Scenario: Direct route on a host without a domain

- **GIVEN** `public_domain` is unset and `media` has `holo.ingress: direct` and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** holo logs the one `info` line that it skips routes, and wires nothing for `media`

#### Scenario: Labels of the other kind

- **GIVEN** `web` has `holo.ingress: public`, `holo.port: "80"`, and its own label `holo.caddy_0: (snippet)`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets its tunnel route labels from holo

#### Scenario: Labels that cancel nothing

- **GIVEN** `media` has `holo.ingress: direct`, `holo.port: "32400"`, and its own labels `caddy: media.example.org` and `caddy.reverse_proxy: 192.0.2.20:80`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets its direct route labels from holo

### Requirement: Caddy ingress network label

When a service in stack `<stack>` gets a direct route through `{{upstreams}}` and already sets `caddy_ingress_network` to another value than `<direct_network>_<stack>`, holo SHALL wire the route without overwriting `caddy_ingress_network` and warn, naming the service but not the value. A host-mode route, or a label naming `<direct_network>_<stack>`, SHALL get no warning.

#### Scenario: Route with its own ingress network

- **GIVEN** `media` in stack `apps` with `holo.ingress: direct`, `holo.port: "32400"`, and `caddy_ingress_network: lan-only`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets its direct route without holo overwriting `caddy_ingress_network`, and holo warns about `caddy_ingress_network` for `media` without naming `lan-only`
- **AND** with `caddy_ingress_network: holo_direct_apps` holo warns about nothing

### Requirement: Tunnel controller label

A container with `holo.ingress.controller: tunnel` SHALL join every discovered managed per-stack tunnel network of a registered stack (plus this stack's own tunnel network if it wires tunnel routes, deduplicated by Docker network name so `holo_tunnel` is reused instead of adding a second key), getting no route labels or warnings. With no networks or any `network_mode`, it SHALL get no entry silently. Other controller values SHALL be ignored.

#### Scenario: Stack with only the controller

- **GIVEN** registered stack `apps` has existing managed tunnel network `holo_tunnel_apps`, and `infra`'s only labelled service is `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo writes `infra/.compose.auto.ingress.yml` attaching `cloudflared` to `holo_tunnel_apps`

#### Scenario: Controller and routed service in the same stack

- **GIVEN** `infra` has `cloudflared` (`holo.ingress.controller: tunnel`) and `tool` (`holo.ingress: private`, `holo.port: "8080"`), and `holo_tunnel_infra` already exists
- **WHEN** holo writes `infra/.compose.auto.ingress.yml`
- **THEN** `holo_tunnel_infra` is declared once under key `holo_tunnel`, and both `tool` and `cloudflared` join `holo_tunnel`

#### Scenario: Fresh infra stack before any routed stack deploys

- **GIVEN** no managed tunnel network exists yet, and `infra` has only `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo writes no `.compose.auto.ingress.yml` for `infra` and creates no tunnel network

#### Scenario: Controller that also asks for a route

- **GIVEN** `cloudflared` has `holo.ingress.controller: tunnel` and `holo.ingress: public`, and `holo_tunnel_apps` exists
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` joins `holo_tunnel_apps`, gets no `dockflare.*` or `holo.ingress.hostname` label, and holo logs no route for it

#### Scenario: Controller on a host without a domain

- **GIVEN** `public_domain` is unset, `holo_tunnel_apps` exists, and `cloudflared` has `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets `holo_tunnel_apps`, and holo logs nothing about `public_domain` for it

#### Scenario: Controller on the host network

- **GIVEN** `cloudflared` has `network_mode: host` and `holo.ingress.controller: tunnel`
- **WHEN** holo writes the ingress file
- **THEN** `cloudflared` gets no entry, and holo warns about nothing for it

### Requirement: Direct controller label

A container with `holo.ingress.controller: direct` SHALL be treated like a tunnel controller, joining every discovered managed per-stack direct network of a registered stack (plus this stack's own direct network if it wires direct routes, deduplicated under `holo_direct`).

#### Scenario: Stack with only Caddy

- **GIVEN** registered stack `media` has existing managed direct network `holo_direct_media`, and `infra`'s only labelled service is `caddy` with `holo.ingress.controller: direct`
- **WHEN** the user runs `holo docker up infra`
- **THEN** holo writes `infra/.compose.auto.ingress.yml` attaching `caddy` to `holo_direct_media`

#### Scenario: Direct controller that asks for a tunnel route

- **GIVEN** `caddy` has `holo.ingress.controller: direct` and `holo.ingress: public`, and `holo_direct_media` exists
- **WHEN** holo writes the ingress file
- **THEN** `caddy` gets `holo_direct_media`, no tunnel network, and no route labels
