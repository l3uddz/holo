## ADDED Requirements

### Requirement: Dockflare UI route

The `<name>` service SHALL carry Dockflare's route labels with the route turned off: `dockflare.enable: "false"`, `dockflare.hostname: "<name>.${HOLO_PUBLIC_DOMAIN:-public-domain-unset.invalid}"`, `dockflare.service: "http://<name>:5000"`, and `dockflare.access.groups: "authenticated-default"`, whatever `dockflare_private_group` is. The user turns the route on by setting `dockflare.enable` to `true` in `compose.local.yml`.

#### Scenario: New service

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** the `dockflare` service in `core/dockflare/compose.yml` has the label `dockflare.enable: "false"`
- **AND** it has the labels `dockflare.hostname: "dockflare.${HOLO_PUBLIC_DOMAIN:-public-domain-unset.invalid}"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "authenticated-default"`

#### Scenario: Host without a public domain

- **GIVEN** `public_domain` is unset, so `HOLO_PUBLIC_DOMAIN` is not in Compose's environment, and `TUNNEL_TOKEN` and `TUNNEL_ID` are stored
- **WHEN** the user runs `holo docker config` for a stack with `core/dockflare`
- **THEN** the configuration is valid
- **AND** the `dockflare` service resolves with `dockflare.enable: "false"` and `dockflare.hostname: "dockflare.public-domain-unset.invalid"`

#### Scenario: Route turned on

- **GIVEN** `public_domain` is `example.com`, and `dockflare_private_group` is `authenticated-sso`
- **WHEN** the user runs `holo docker override dockflare --label dockflare.enable=true`
- **THEN** the `dockflare` service resolves with `dockflare.enable: "true"`, `dockflare.hostname: "dockflare.example.com"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "authenticated-default"`

#### Scenario: Login before the UI

- **GIVEN** the route is turned on, the stack is up, and Cloudflare Access protects `dockflare.example.com`, through the application that Dockflare creates for `authenticated-default` or a wildcard application for `*.example.com`
- **WHEN** a browser without a Cloudflare Access session opens `https://dockflare.example.com`
- **THEN** it gets the Cloudflare Access login, not the Dockflare UI
- **AND** after a login with an identity that the policy admits, it gets the Dockflare UI

## MODIFIED Requirements

### Requirement: Dockflare web UI

The `<name>` service SHALL publish container port 5000 on host port 5000 at `127.0.0.1` only, in the long port syntax, whatever `lan_ip` is. The template SHALL add no `holo.ingress` label, so holo plans no tunnel route for the UI and never adds `<name>` to `tunnel_network`. Its comments SHALL say how to reach the UI through an SSH tunnel, that a wider binding belongs in `compose.local.yml` after the setup wizard is done, and how to turn on the UI route.

#### Scenario: Host with a LAN address

- **GIVEN** `lan_ip` is `192.0.2.10`, and the host runs Docker Engine 28.0.0 or newer
- **WHEN** the Dockflare stack is up
- **THEN** the setup wizard is reachable at `http://127.0.0.1:5000` on the host, and not at `http://192.0.2.10:5000`

#### Scenario: Setup from another machine

- **GIVEN** the Dockflare stack is up on the host `server`
- **WHEN** the user runs `ssh -L 5000:127.0.0.1:5000 server` on their own machine
- **THEN** the wizard is reachable at `http://127.0.0.1:5000` on that machine

#### Scenario: No holo route for the UI

- **GIVEN** `public_domain` is `example.com`, and the UI route is turned on
- **WHEN** the user runs `holo docker config` for a stack with `core/dockflare`
- **THEN** `compose.auto.ingress.yml` gives `dockflare-cloudflared` the tunnel network, and has no entry for `dockflare`
- **AND** holo logs no route for `dockflare`

### Requirement: Dockflare template networks

The template SHALL declare two networks: `<name>_internal` with `internal: true`, and `<name>_egress`. `<name>-redis` and `<name>-socket-proxy` SHALL join only `<name>_internal`. `<name>` SHALL join both, so it reaches the Cloudflare API, and SHALL NOT join `default`, so services on `docker_network` or `tunnel_network` cannot reach it. `<name>-cloudflared` SHALL join `default` and `<name>_egress` in the template, so it reaches `<name>:5000`.

#### Scenario: Backends without internet access

- **WHEN** Compose resolves a stack with `core/dockflare`
- **THEN** `dockflare-redis` and `dockflare-socket-proxy` are only on the network `dockflare_internal`, which has no route outside the host
- **AND** `dockflare` is on `dockflare_internal` and `dockflare_egress`, and not on `docker_network`

#### Scenario: Peer on the stack's network

- **GIVEN** the Dockflare stack is up, and another container is on `docker_network`
- **WHEN** that container connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

#### Scenario: Cloudflared reaches the UI

- **GIVEN** `tunnel_network` is `holo_tunnel` and `docker_network` is `holo`
- **WHEN** Compose resolves a stack with `core/dockflare` for `holo docker config`
- **THEN** `dockflare-cloudflared` is on `holo`, `dockflare_egress`, and `holo_tunnel`

#### Scenario: Peer on the tunnel network

- **GIVEN** the Dockflare stack is up, and a routed service, not in host network mode, is on `tunnel_network`
- **WHEN** that service connects to `dockflare:5000`
- **THEN** the connection fails, because the two share no network

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set TUNNEL_TOKEN` and `holo env set TUNNEL_ID`, set `public_domain`, make `${HOLO_DATA_DIR}/<name>` writable by `uid`, run `holo docker up`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, and optionally turn on the UI route with `holo docker override <name> --label dockflare.enable=true`. The lines SHALL name no value.

#### Scenario: Created from the template

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo config set public_domain`, and `holo docker up`
- **AND** an `info` line names `holo docker override dockflare --label dockflare.enable=true`
