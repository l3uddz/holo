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
- **THEN** holo writes no `compose.auto.ingress.yml`, and runs the same `docker` commands as without this feature
