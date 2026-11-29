## MODIFIED Requirements

### Requirement: Dockflare UI route

The `<name>` service SHALL carry Dockflare's route labels with the route turned on and public: `dockflare.enable: "true"`, `dockflare.hostname: "<name>.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"`, `dockflare.service: "http://<name>:5000"`, and `dockflare.access.groups: "public-default-bypass"`, whatever `dockflare_public_group` is. `holo docker new --template dockflare` SHALL fail, and create nothing, while `public_domain` is unset.

#### Scenario: New service

- **GIVEN** `public_domain` is `example.com`
- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** the `dockflare` service in `core/dockflare/compose.yml` has the label `dockflare.enable: "true"`
- **AND** it has the labels `dockflare.hostname: "dockflare.${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "public-default-bypass"`

#### Scenario: Host without a public domain

- **GIVEN** `public_domain` is unset
- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** holo fails with an error that names `holo config set public_domain`
- **AND** `core/dockflare` does not exist

#### Scenario: Route turned on

- **GIVEN** `public_domain` is `example.com`, and `dockflare_public_group` is `public-sso`
- **WHEN** the user runs `holo docker config` for a stack with `core/dockflare` and no `compose.local.yml`
- **THEN** the `dockflare` service resolves with `dockflare.enable: "true"`, `dockflare.hostname: "dockflare.example.com"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "public-default-bypass"`

#### Scenario: Domain unset later

- **GIVEN** the stack has `core/dockflare`, `TUNNEL_TOKEN` and `TUNNEL_ID` are stored, and `public_domain` is unset
- **WHEN** the user runs `holo docker config`
- **THEN** Compose fails with the hint `run holo config set public_domain <domain>`

#### Scenario: Route made private

- **GIVEN** `public_domain` is `example.com`
- **WHEN** the user runs `holo docker override dockflare --label dockflare.access.groups=authenticated-default`
- **THEN** the `dockflare` service resolves with `dockflare.enable: "true"`, `dockflare.hostname: "dockflare.example.com"`, `dockflare.service: "http://dockflare:5000"`, and `dockflare.access.groups: "authenticated-default"`

#### Scenario: Login before the UI

- **GIVEN** the stack is up and the setup wizard is done
- **WHEN** a browser opens `https://dockflare.example.com`
- **THEN** it gets Dockflare's own login page, and the Dockflare UI only after a login

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set`, make `${HOLO_DATA_DIR}/<name>` writable, run `holo docker up`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, then use the UI at `https://<name>.<public_domain>`, and optionally run `holo docker access <name> --email <you>`. The lines SHALL name no secret.

#### Scenario: Created from the template

- **GIVEN** `public_domain` is `example.com`
- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo docker up`, and `https://dockflare.example.com`
- **AND** an `info` line names `holo docker access dockflare --email`
