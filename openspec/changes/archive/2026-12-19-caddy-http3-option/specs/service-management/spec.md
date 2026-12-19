## ADDED Requirements

### Requirement: Built-in template questions and answers

A built-in template with questions (`caddy`) SHALL accept `--set <question>=<answer>`, prompt on a terminal (or take defaults without one), validate `--set` and collect answers before creating or registering `infra`, and write `# holo-answers: <json>` on line 3 (counted in the header checksum). Built-in templates without questions (`dockflare`, `autoheal`) SHALL refuse `--set` and create nothing.

#### Scenario: Built-in template with a question

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=true`
- **THEN** holo creates `caddy/compose.yml` in `infra` with HTTP/3 enabled and sends no network request

#### Scenario: Built-in template without questions refuses --set

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare --set http3=true`
- **THEN** holo fails with an error that the built-in template `dockflare` has no questions and takes no `--set`, and creates nothing

### Requirement: Caddy HTTP/3 option

The built-in `caddy` template SHALL define a `yes-no` question `http3` with default `false`. When `http3` is `false`, `caddy/compose.yml` SHALL omit `443/udp` and set `holo.caddy.servers.protocols: "h1 h2"`, and post-create next steps SHALL omit UDP 443. When `http3` is `true`, `caddy/compose.yml` SHALL publish `443/udp`, omit `holo.caddy.servers.protocols`, and note `net.core.rmem_max`/`net.core.wmem_max` tuning in its comments and post-create next steps.

#### Scenario: Default HTTP/3 disabled

- **GIVEN** one stack is registered
- **WHEN** a script runs `holo docker new caddy --template caddy` without `--set`
- **THEN** `caddy/compose.yml` publishes `80/tcp` and `443/tcp`, does not publish `443/udp`, and sets the label `holo.caddy.servers.protocols: "h1 h2"` on the `caddy` service

#### Scenario: HTTP/3 enabled

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=true`
- **THEN** `caddy/compose.yml` publishes `80/tcp`, `443/tcp`, and `443/udp`, does not set `holo.caddy.servers.protocols`, and its comments mention `net.core.rmem_max` and `net.core.wmem_max`

#### Scenario: Created from the template with HTTP/3 on

- **GIVEN** `media` is the only registered stack
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=true`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, UDP 443, `net.core.rmem_max`, `net.core.wmem_max`, `install -d -o`, `public_ip`, `Zone: Zone: Read`, `Zone: DNS: Edit`, `holo docker up infra`, and `holo.ingress: direct`

## MODIFIED Requirements

### Requirement: Managed template files

A file from a built-in template SHALL begin with the line `# holo-template: template=<template> version=<n> service=<name> sha256=<hex>`, then an LF. `<n>` is the template's version in this holo, and `<hex>` is the lowercase SHA-256 of every byte after that LF. The next line SHALL say that holo manages the file, that its header decides how holo renders it, and that changes belong in `compose.local.yml`. Line 3 adds `# holo-answers:` for questions. Files from `--image` SHALL get no header.

#### Scenario: Header of a new Dockflare service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the first line of `dockflare/compose.yml` is `# holo-template: template=dockflare version=<n> service=dockflare sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: Header and answers of a new Caddy service

- **GIVEN** one stack is registered
- **WHEN** a script runs `holo docker new caddy --template caddy` without a terminal
- **THEN** the first line of `caddy/compose.yml` is `# holo-template: template=caddy version=8 service=caddy sha256=<hex>`
- **AND** the third line is `# holo-answers: {"http3":false}`, and `<hex>` matches every byte after the first LF

#### Scenario: No header for an image

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `whoami/compose.yml` does not start with `# holo-template:`

### Requirement: Caddy service

The `<name>` service SHALL run as `${HOLO_UID}:${HOLO_GID}` with a read-only root filesystem, no capabilities, `no-new-privileges`, and the sysctl `net.ipv4.ip_unprivileged_port_start` set to `0`. It SHALL publish `80/tcp` and `443/tcp` (plus `443/udp` when `http3` is `true`), and SHALL bind-mount `${HOLO_DATA_DIR}/<name>` to `/data`, with `XDG_CONFIG_HOME` set to `/data/config`, so that Caddy keeps all its state in that one folder.

#### Scenario: Data paths

- **GIVEN** `data_dir` is `/srv/data`
- **WHEN** the user runs `holo docker up` for a stack with `caddy`
- **THEN** holo creates `/srv/data/caddy` if it is missing, and Caddy keeps its certificates under `/srv/data/caddy/caddy` and its saved configuration under `/srv/data/caddy/config`

### Requirement: Next steps after a Caddy template

After it creates a service from the Caddy template, holo SHALL log `info` lines with the next steps: allow TCP 80 and 443 (plus UDP 443 if `http3` is `true`), create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, set `public_ip` and give the token `Zone: Zone: Read` and `Zone: DNS: Edit` so that `up` creates the DNS records, or else create DNS-only records by hand, run `holo docker up infra`, and give services the labels `holo.ingress: direct` and `holo.port`.

#### Scenario: Created from the template

- **GIVEN** `media` is the only registered stack
- **WHEN** a script runs `holo docker new caddy --template caddy`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, `install -d -o`, `public_ip`, `Zone: Zone: Read`, `Zone: DNS: Edit`, a DNS-only record, `holo docker up infra`, `holo docker new <stack>/<name>`, and `holo.ingress: direct`
- **AND** stderr does not ask the user to allow UDP 443
