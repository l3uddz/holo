# service-ingress Specification

## Purpose

Define how holo turns a service's `holo.ingress` and `holo.port` labels into a route, so that a shared service gets the right route on each host without hand-written labels: a tunnel route through a Cloudflare tunnel run by Dockflare, or a direct route through Caddy for traffic that must not pass through Cloudflare.

## Requirements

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

holo SHALL keep the old ingress file while resolving the configuration and omit it from that resolution. It SHALL replace it atomically after planning when there is wiring, or remove it after an empty plan or failed resolution. `holo docker down` SHALL omit the ingress file throughout and remove it after Compose returns.

#### Scenario: Generate twice

- **GIVEN** a stack with one public service
- **WHEN** the user runs `holo docker config` twice
- **THEN** both runs write the same `.compose.auto.ingress.yml`

#### Scenario: Route removed

- **GIVEN** an earlier run wrote `.compose.auto.ingress.yml` for `web`
- **WHEN** `web` changes to `holo.ingress: none` and the user runs `holo docker config`
- **THEN** no `.compose.auto.ingress.yml` remains

#### Scenario: Interrupted resolution

- **GIVEN** a previous run wrote an ingress file
- **WHEN** a signal stops holo during the Compose resolution used to plan routes
- **THEN** the ingress file keeps its original bytes

#### Scenario: Failed resolution

- **GIVEN** a previous run wrote an ingress file
- **WHEN** Compose cannot resolve the configuration used to plan routes
- **THEN** holo removes the old ingress file

#### Scenario: Down with an old ingress file

- **GIVEN** a previous run wrote an ingress file
- **WHEN** holo runs `docker compose down`
- **THEN** the command omits the ingress file and holo removes it after the command returns

### Requirement: Note on a removed ingress file

When an empty plan removes an existing ingress file, holo SHALL log the note `removed .compose.auto.ingress.yml: no service has a route`, as a debug line when quiet. It SHALL log nothing when there was no file.

#### Scenario: Last route removed

- **GIVEN** an earlier run wrote `.compose.auto.ingress.yml` for `web`
- **WHEN** `web` changes to `holo.ingress: none` and the user runs `holo docker config`
- **THEN** holo logs `· removed .compose.auto.ingress.yml: no service has a route` once
- **AND** a later `holo docker config` logs nothing about the file

### Requirement: Route target

For a service on a Docker network, holo SHALL set `dockflare.service` to `http://<target>:<port>`. The target SHALL be the service's resolved `hostname` when it sets one, and the Compose service name otherwise. Docker resolves both on the tunnel network.

#### Scenario: Service with an internal hostname

- **GIVEN** the service `web` with `hostname: web.internal`, `holo.ingress: public`, and `holo.port: "8080"`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets `dockflare.service: "http://web.internal:8080"` and `dockflare.hostname: "web.example.com"`

#### Scenario: Service without a hostname

- **GIVEN** the service `web` that sets no `hostname`, with `holo.ingress: public` and `holo.port: "8080"`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets `dockflare.service: "http://web:8080"`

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

### Requirement: Host-mode services

For a service with `network_mode: host`, holo SHALL attach no network. For a tunnel route it SHALL set `dockflare.service` to `http://<lan_ip>:<port>`. For a direct route it SHALL set `holo.caddy.reverse_proxy` to `<lan_ip>:<port>`. For both route types, holo SHALL put an IPv6 `lan_ip` in brackets. When `lan_ip` is unset, holo SHALL warn that the service needs `lan_ip` and wire no route. For any other `network_mode`, such as `service:vpn` or `none`, holo SHALL warn and wire no route.

#### Scenario: Host-mode service

- **GIVEN** `lan_ip` is `192.0.2.10` and the service `media` with `network_mode: host`, `holo.ingress: private`, and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `dockflare.service: "http://192.0.2.10:32400"` and no `networks` entry

#### Scenario: Tunnel host-mode service with an IPv6 address

- **GIVEN** `lan_ip` is `2001:db8::10` and the service `media` with `network_mode: host`, `holo.ingress: private`, and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets `dockflare.service: "http://[2001:db8::10]:32400"` and no `networks` entry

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

### Requirement: Own Dockflare labels win

When a service that asks for `public` or `private` already has any label that starts with `dockflare.`, holo SHALL attach it to the tunnel network as usual, and SHALL write no `dockflare.*` or `holo.ingress.hostname` label for it. Such a service SHALL need no `holo.port`, no hostname-label name, and no `public_domain`.

#### Scenario: Path rules set by the service

- **GIVEN** the service `feed` with `holo.ingress: public` and its own `dockflare.0.hostname` and `dockflare.0.path` labels
- **WHEN** holo writes the ingress file
- **THEN** `feed` gets the tunnel network and no labels from holo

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

### Requirement: Both kinds in one stack

When a stack has tunnel and direct routes, holo SHALL declare `holo_tunnel` before `holo_direct` in the ingress file. When `tunnel_network` and `direct_network` are the same name, holo SHALL still declare both keys, each with that name, and attach each service under the key of its own kind. A network whose name is `docker_network` SHALL use the `default` key instead, and that rule wins.

#### Scenario: Public and direct services

- **GIVEN** the service `web` with `holo.ingress: public` and `media` with `holo.ingress: direct`, both with a port and on the default network
- **WHEN** holo writes the ingress file
- **THEN** its `networks` section declares `holo_tunnel`, then `holo_direct`, and `web` joins `holo_tunnel` while `media` joins `holo_direct`

#### Scenario: One network for both kinds

- **GIVEN** `tunnel_network` and `direct_network` are both `holo_edge`, and the services `web` and `media` as above
- **WHEN** holo writes the ingress file
- **THEN** it declares `holo_tunnel` and `holo_direct`, each with the name `holo_edge`

#### Scenario: One network for everything

- **GIVEN** `docker_network`, `tunnel_network`, and `direct_network` are all `holo`, and the services `web` and `media` as above
- **WHEN** holo writes the ingress file
- **THEN** it declares no network, and both services get only their labels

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

#### Scenario: Direct route on a host without a domain

- **GIVEN** `public_domain` is unset and the service `media` with `holo.ingress: direct` and `holo.port: "32400"`
- **WHEN** holo writes the ingress file
- **THEN** holo logs the one `info` line that it skips routes, and wires nothing for `media`

#### Scenario: Labels of the other kind

- **GIVEN** the service `web` with `holo.ingress: public`, `holo.port: "80"`, and its own label `holo.caddy_0: (snippet)`
- **WHEN** holo writes the ingress file
- **THEN** `web` gets its tunnel route labels from holo

#### Scenario: Labels that cancel nothing

- **GIVEN** the service `media` with `holo.ingress: direct`, `holo.port: "32400"`, and its own labels `caddy: media.example.org` and `caddy.reverse_proxy: 192.0.2.20:80`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets its direct route labels from holo

### Requirement: Caddy ingress network label

When a service gets a direct route through `{{upstreams}}` and has the label `caddy_ingress_network` with another value than `direct_network`, holo SHALL wire the route and warn, naming the service but not the value, that Caddy looks for its upstreams only on that network. A host-mode route, or a label that names `direct_network`, SHALL get no warning.

#### Scenario: Route with its own ingress network

- **GIVEN** the service `media` with `holo.ingress: direct`, `holo.port: "32400"`, and `caddy_ingress_network: lan-only`
- **WHEN** holo writes the ingress file
- **THEN** `media` gets its direct route, and holo warns about `caddy_ingress_network` for `media` without naming `lan-only`
- **AND** with `caddy_ingress_network: holo_direct` holo warns about nothing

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

### Requirement: Direct controller check after up

When `holo docker up` wired at least one direct route, holo SHALL run the controller check with `label=holo.ingress.controller=direct`, after the tunnel check, with the same rules. Its warnings, also the one for a failed `docker ps`, SHALL name that label, and the one for no container SHALL say that it serves direct routes.

#### Scenario: Direct routes without Caddy

- **GIVEN** the service `media` gets a direct route, no service gets a tunnel route, and no running container has the label `holo.ingress.controller=direct`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs only `docker ps --filter label=holo.ingress.controller=direct --filter status=running --format {{.ID}}`, warns that it found no running container with that label, and the command exits with code 0

#### Scenario: Both kinds of route

- **GIVEN** the service `web` gets a public route and `media` a direct route
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs the `docker ps` check for the tunnel label, then the one for the direct label
