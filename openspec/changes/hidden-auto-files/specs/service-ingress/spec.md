# Spec Delta

## MODIFIED Requirements

### Requirement: Ingress intent labels

A service SHALL ask for a route with the label `holo.ingress` set to `public`, `private`, or `direct`, and give its container port with `holo.port`, a decimal number from 1 to 65535. `none` SHALL mean no route and SHALL be silent. holo SHALL read both labels from the resolved configuration, after the stack-root file, the service file, and its local override are merged.

#### Scenario: Public service

- **GIVEN** `public_domain` is `example.com` and the service `web` has the labels `holo.ingress: public` and `holo.port: "8080"`
- **WHEN** the user runs `holo docker config`
- **THEN** holo wires a public tunnel route for `web`

#### Scenario: Direct service

- **GIVEN** `public_domain` is `example.com` and the service `media` has the labels `holo.ingress: direct` and `holo.port: "32400"`
- **WHEN** the user runs `holo docker config`
- **THEN** holo wires a direct route through Caddy for `media`

#### Scenario: Route turned off on one host

- **GIVEN** `web/compose.yml` sets `holo.ingress: public`, and `web/compose.local.yml` sets `holo.ingress: none`
- **WHEN** the user runs `holo docker up`
- **THEN** holo wires no route for `web` and logs no warning for it

#### Scenario: Service without intent

- **GIVEN** no service sets `holo.ingress` or `holo.ingress.controller`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes no `.compose.auto.ingress.yml`, and runs the same `docker` commands as without this feature

### Requirement: Generated ingress file

When holo adds labels or networks to at least one service, it SHALL write `.compose.auto.ingress.yml` in the stack root, after the generated header, with those networks and labels. It SHALL declare `tunnel_network` as an external network under the key `holo_tunnel`, and `direct_network` under the key `holo_direct`, each only when a service joins it under that key. holo SHALL quote every name and value and write `$` as `$$`. Otherwise holo SHALL write no ingress file.

#### Scenario: One public service

- **GIVEN** `public_domain` is `example.com`, the defaults for `tunnel_network` and `dockflare_public_group`, and the service `web` with `holo.ingress: public` and `holo.port: "8080"` on the default network
- **WHEN** holo writes the ingress file
- **THEN** the file holds, after the header:

  ```yaml
  networks:
    holo_tunnel:
      name: "holo_tunnel"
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

- **GIVEN** `dockflare_private_group` is `authenticated-sso` and the service `admin` with `holo.ingress: private` and `holo.port: "9000"`
- **WHEN** holo writes the ingress file
- **THEN** `admin` gets `dockflare.access.groups: "authenticated-sso"` and `dockflare.hostname: "admin.example.com"`

### Requirement: Fresh ingress on every run

Before it reads the resolved configuration, holo SHALL remove any old `.compose.auto.ingress.yml`, so its own earlier labels and networks never count as the service's own. `holo docker down` SHALL remove the file and SHALL NOT write a new one.

#### Scenario: Generate twice

- **GIVEN** a stack with one public service
- **WHEN** the user runs `holo docker config` twice
- **THEN** both runs write the same `.compose.auto.ingress.yml`

#### Scenario: Route removed

- **GIVEN** an earlier run wrote `.compose.auto.ingress.yml` for `web`
- **WHEN** `web` changes to `holo.ingress: none` and the user runs `holo docker config`
- **THEN** no `.compose.auto.ingress.yml` remains

### Requirement: Tunnel controller label

A container that serves tunnel routes, such as cloudflared, SHALL be marked with the label `holo.ingress.controller` set to `tunnel`. holo SHALL attach such a service to the tunnel network without `public_domain`, `holo.port`, or a hostname-label name, and SHALL write no route labels for it. Such a service SHALL get no route and no route warning, whatever its other labels. A service with `network_mode` SHALL get nothing and no warning. A value other than `tunnel` or `direct` SHALL be ignored.

#### Scenario: Stack with only the controller

- **GIVEN** `holo_tunnel` does not exist, and the stack's only service with ingress labels is `cloudflared` with `holo.ingress.controller: tunnel`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes `.compose.auto.ingress.yml` that attaches `cloudflared` to `holo_tunnel`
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

### Requirement: Direct controller label

A container that serves direct routes, such as Caddy, SHALL be marked with the label `holo.ingress.controller` set to `direct`. holo SHALL treat it as it treats a tunnel controller, with `direct_network` in place of `tunnel_network`.

#### Scenario: Stack with only Caddy

- **GIVEN** `holo_direct` does not exist, and the stack's only service with ingress labels is `caddy` with `holo.ingress.controller: direct`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes `.compose.auto.ingress.yml` that attaches `caddy` to `holo_direct`, and runs `docker network create --label holo.managed=true holo_direct`

#### Scenario: Direct controller that asks for a tunnel route

- **GIVEN** the service `caddy` with `holo.ingress.controller: direct` and `holo.ingress: public`
- **WHEN** holo writes the ingress file
- **THEN** `caddy` gets the direct network, no tunnel network, and no route labels
