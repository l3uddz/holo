## ADDED Requirements

### Requirement: Direct route labels

For a direct route of a service on a Docker network, holo SHALL write the labels `holo.caddy` set to `<service>.<public_domain>`, `holo.caddy.reverse_proxy` set to `{{upstreams <port>}}`, and `holo.ingress.hostname` set to the hostname.

#### Scenario: One direct service

- **GIVEN** `public_domain` is `example.com`, the defaults for `docker_network` and `direct_network`, and the service `media` with `holo.ingress: direct` and `holo.port: "32400"` on the default network
- **WHEN** holo writes the ingress file
- **THEN** the file holds, after the header:

  ```yaml
  networks:
    holo_direct:
      name: "holo_direct"
      external: true
  services:
    "media":
      networks:
        default: {}
        holo_direct: {}
      labels:
        holo.caddy: "media.example.com"
        holo.caddy.reverse_proxy: "{{upstreams 32400}}"
        holo.ingress.hostname: "media.example.com"
  ```

### Requirement: Direct network attachment

holo SHALL attach each service that asks for `direct`, and each direct controller, to `direct_network` under the key `holo_direct`. The rules for the default network, for `network_mode`, and for the `default` key SHALL be those of the tunnel network, with `direct_network` in place of `tunnel_network`.

#### Scenario: Direct network on the stack's own network

- **GIVEN** `docker_network` and `direct_network` are both `holo`, and the service `media` with `holo.ingress: direct` on the default network
- **WHEN** holo writes the ingress file
- **THEN** the file declares no `holo_direct` network and gives `media` no `networks` entry, only its labels

### Requirement: Own Caddy labels win

When a service that asks for `direct` already has a label `holo.caddy` or `holo.caddy_<n>`, where `<n>` is a decimal number, or one that starts with either of them followed by `.`, holo SHALL attach it to the direct network as usual, and SHALL write no `holo.caddy*` or `holo.ingress.hostname` label for it. Such a service SHALL need no `holo.port`, no hostname-label name, and no `public_domain`. No other label SHALL count, and `holo.caddy*` labels SHALL not count for a tunnel route.

#### Scenario: Site set by the service

- **GIVEN** the service `media` with `holo.ingress: direct` and its own labels `holo.caddy: media.example.org` and `holo.caddy.reverse_proxy: "{{upstreams 32400}}"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets the direct network and no labels from holo

#### Scenario: Labels of the other kind

- **GIVEN** the service `web` with `holo.ingress: public`, `holo.port: "80"`, and its own label `holo.caddy_0: (snippet)`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets its tunnel route labels from holo

#### Scenario: Labels that cancel nothing

- **GIVEN** the service `media` with `holo.ingress: direct`, `holo.port: "32400"`, and its own labels `caddy: media.example.org` and `caddy_ingress_network: other`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets its direct route labels from holo

### Requirement: Direct controller label

A container that serves direct routes, such as Caddy, SHALL be marked with the label `holo.ingress.controller` set to `direct`. holo SHALL treat it as it treats a tunnel controller, with `direct_network` in place of `tunnel_network`.

#### Scenario: Stack with only Caddy

- **GIVEN** `holo_direct` does not exist, and the stack's only service with ingress labels is `caddy` with `holo.ingress.controller: direct`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes `compose.auto.ingress.yml` that attaches `caddy` to `holo_direct`, and runs `docker network create --label holo.managed=true holo_direct`

### Requirement: Direct controller check after up

When `holo docker up` wired at least one direct route, holo SHALL run the controller check with `label=holo.ingress.controller=direct`, after the tunnel check, with the same rules. Its warning SHALL name that label and say that it serves direct routes.

#### Scenario: Direct routes without Caddy

- **GIVEN** the service `media` gets a direct route, no service gets a tunnel route, and no running container has the label `holo.ingress.controller=direct`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs only `docker ps --filter label=holo.ingress.controller=direct --filter status=running --format {{.ID}}`, warns that it found no running container with that label, and the command exits with code 0

#### Scenario: Both kinds of route

- **GIVEN** the service `web` gets a public route and `media` a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs the `docker ps` check for the tunnel label, then the one for the direct label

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

- **GIVEN** `app/web/compose.yml` sets `holo.ingress: public`, and `app/web/compose.local.yml` sets `holo.ingress: none`
- **WHEN** the user runs `holo docker up`
- **THEN** holo wires no route for `web` and logs no warning for it

#### Scenario: Service without intent

- **GIVEN** no service sets `holo.ingress` or `holo.ingress.controller`
- **WHEN** the user runs `holo docker up`
- **THEN** holo writes no `compose.auto.ingress.yml`, and runs the same `docker` commands as without this feature

### Requirement: Generated ingress file

When holo adds labels or networks to at least one service, it SHALL write `compose.auto.ingress.yml` in the stack root, after the generated header, with those networks and labels. It SHALL declare `tunnel_network` as an external network under the key `holo_tunnel`, and `direct_network` under the key `holo_direct`, each only when a service joins it under that key. holo SHALL quote every name and value and write `$` as `$$`. Otherwise holo SHALL write no ingress file.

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

### Requirement: Host-mode services

For a service with `network_mode: host`, holo SHALL attach no network. For a tunnel route it SHALL set `dockflare.service` to `http://<lan_ip>:<port>`, and for a direct route `holo.caddy.reverse_proxy` to `<lan_ip>:<port>`, with an IPv6 `lan_ip` in brackets. When `lan_ip` is unset, holo SHALL warn that the service needs `lan_ip` and wire no route. For any other `network_mode`, such as `service:vpn` or `none`, holo SHALL warn and wire no route.

#### Scenario: Host-mode service

- **GIVEN** `lan_ip` is `192.0.2.10` and the service `media` with `network_mode: host`, `holo.ingress: private`, and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `dockflare.service: "http://192.0.2.10:32400"` and no `networks` entry

#### Scenario: Shared network namespace

- **GIVEN** the service `app` with `network_mode: service:vpn` and `holo.ingress: public`
- **WHEN** holo writes the ingress file
- **THEN** holo warns that it cannot route a service with that network mode, and wires no route for `app`

#### Scenario: Direct host-mode service

- **GIVEN** `lan_ip` is `192.0.2.10` and the service `media` with `network_mode: host`, `holo.ingress: direct`, and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `holo.caddy.reverse_proxy: "192.0.2.10:32400"` and no `networks` entry

#### Scenario: Direct host-mode service with an IPv6 address

- **GIVEN** `lan_ip` is `2001:db8::10` and the service `media` with `network_mode: host`, `holo.ingress: direct`, and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `holo.caddy.reverse_proxy: "[2001:db8::10]:32400"`

### Requirement: Routes that cannot be wired

holo SHALL deploy a service without a route, and SHALL never fail the command, when its route cannot be wired. It SHALL warn, naming the service but no label values, for:
- a `holo.ingress` value other than `public`, `private`, `direct`, or `none`;
- a missing or invalid `holo.port`;
- a service name that is not a lowercase DNS label.

When `public_domain` is unset, it SHALL log one `info` line for the stack and wire no route.

#### Scenario: Unknown intent

- **GIVEN** the service `web` with `holo.ingress: funnel`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that `web` has an unsupported `holo.ingress` value, wires no route for it, and the stack still starts

#### Scenario: Name that is not a hostname

- **GIVEN** the service `web_ui` with `holo.ingress: public` and `holo.port: "80"`
- **WHEN** holo writes the ingress file
- **THEN** holo warns that `web_ui` is not a valid hostname label and wires no route for it

#### Scenario: Host without a domain

- **GIVEN** `public_domain` is unset and two services ask for `public`
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs one `info` line that it skips routes because `public_domain` is unset, and writes no ingress file

### Requirement: Order of the route checks

holo SHALL check each service in this order and stop at the first match:
1. no `holo.ingress`, or `none`: no change;
2. an unknown value: warn;
3. a `network_mode` other than `host`: warn;
4. own route labels of the route's kind: network only;
5. a name another registered stack uses: no route;
6. no `public_domain`: no route;
7. a bad `holo.port`: warn;
8. a name that is not a hostname label: warn;
9. host mode without `lan_ip`: warn.

A service that passes every check SHALL get its route.

#### Scenario: Duplicate name gets no route

- **GIVEN** the service `web` with `holo.ingress: public` and `holo.port: "80"`, and a registered stack `media` that also has a service directory `web`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets no route and no tunnel network, because the alias and hostname would point at both containers

#### Scenario: Own labels on a host without a domain

- **GIVEN** `public_domain` is unset and the service `feed` with `holo.ingress: public` and its own `dockflare.hostname` label
- **WHEN** holo writes the ingress file
- **THEN** `feed` gets the tunnel network, and holo warns about nothing for it

### Requirement: Route logs

For each route it wires, holo SHALL log an `info` line with the service, its hostname, and whether the route is public, private, or direct.

#### Scenario: Wired route

- **WHEN** holo wires the public route for `web`
- **THEN** stderr holds an `info` line that names `web`, `web.example.com`, and `public`

#### Scenario: Wired direct route

- **WHEN** holo wires the direct route for `media`
- **THEN** stderr holds an `info` line that names `media`, `media.example.com`, and `direct`

### Requirement: Tunnel controller label

A container that serves tunnel routes, such as cloudflared, SHALL be marked with the label `holo.ingress.controller` set to `tunnel`. holo SHALL attach such a service to the tunnel network without `public_domain`, `holo.port`, or a hostname-label name, and SHALL write no route labels for it. Such a service SHALL get no route and no route warning, whatever its other labels. A service with `network_mode` SHALL get nothing and no warning. A value other than `tunnel` or `direct` SHALL be ignored.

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
