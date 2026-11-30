## MODIFIED Requirements

### Requirement: Create a service from the template

`holo docker new [<stack>/]<name> --image <image> [--core]` SHALL create `app/<name>/compose.yml`, or `core/<name>/compose.yml` with `--core`, from holo's template in that registered stack, and log its path. Without `<stack>/`, holo SHALL use the only registered stack other than `infra`, and fail otherwise with the stacks to choose from. The name SHALL be a lowercase DNS label. holo SHALL refuse a name whose directory exists in either group of any registered stack, and never overwrite a file.

#### Scenario: New app service

- **GIVEN** the only registered stack is `media`
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** holo creates `app/whoami/compose.yml` in `media` with `image: "traefik/whoami:v1.10"`
- **AND** `holo docker ls` shows `enabled   app/whoami`

#### Scenario: Stack named in the address

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
- **THEN** holo creates `app/plex/compose.yml` in `media`

#### Scenario: Several stacks and none named

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo docker new <stack>/plex` and the registered names `base, media`, and creates nothing

#### Scenario: Infra left out

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo creates `app/plex/compose.yml` in `media`

#### Scenario: Only infra registered

- **GIVEN** `infra` is the only registered stack
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo stack new <name>` and `holo docker new infra/plex`, and creates nothing

#### Scenario: App in infra by name

- **GIVEN** the stack `infra` is registered
- **WHEN** the user runs `holo docker new infra/tool --image example/tool`
- **THEN** holo creates `app/tool/compose.yml` in `infra`

#### Scenario: Core service

- **WHEN** the user runs `holo docker new media/db --core --image postgres:17`
- **THEN** holo creates `core/db/compose.yml` in `media`

#### Scenario: Group in the address

- **WHEN** the user runs `holo docker new core/db --image postgres:17`, or `holo docker new media/core/db --image postgres:17`
- **THEN** holo fails with an error that says to use `--core`, and creates nothing

#### Scenario: Name used in the other group

- **GIVEN** `core/web` exists in `media`
- **WHEN** the user runs `holo docker new media/web --image nginx:1.27`
- **THEN** holo fails with an error that `core/web` already exists, because Compose would merge the two services

#### Scenario: Name used in another registered stack

- **GIVEN** the registered stack `media` has the service `app/web`
- **WHEN** the user runs `holo docker new base/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists in the stack `media`, because stacks share their networks, and creates nothing

#### Scenario: Name that is not a hostname label

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web_ui --image nginx:1.27`, or uses the name `web-`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates nothing

### Requirement: Template option

`holo docker new [<stack>/]<name> --template <template>` SHALL create `core/<name>/compose.yml` from that built-in template, with the stack choice and name checks of `--image`; an infra template goes to `infra`. The templates are `dockflare`, `caddy` and `autoheal`. holo SHALL need exactly one of `--image` and `--template`, and refuse `--template` with `--image` or a route option, and an unknown template with an error that lists the known ones. Each refusal SHALL create nothing.

#### Scenario: New service from a built-in template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** holo creates `core/dockflare/compose.yml` from the Dockflare template, in the stack `infra`
- **AND** `holo docker ls infra` shows `enabled   core/dockflare`

#### Scenario: Neither image nor template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web`
- **THEN** holo fails with a usage error that names `--image` and `--template` as the missing arguments, and creates nothing

#### Scenario: Template with an image

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare --image nginx:1.27`
- **THEN** holo fails with a usage error that names `--template` and `--image`, exits with code 2, and creates nothing

#### Scenario: Template with an ingress option

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare` with one of `--public 5000`, `--private 5000` or `--direct 5000`
- **THEN** holo fails with a usage error that names `--template` and that option, exits with code 2, and creates nothing

#### Scenario: Unknown template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new proxy --template traefik`
- **THEN** holo fails with an error that names `dockflare`, `caddy` and `autoheal` as the possible values, and creates nothing

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set`, make `${HOLO_DATA_DIR}/<name>` writable, run `holo docker up infra`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, then use the UI at `https://<name>.<public_domain>`, and optionally run `holo docker access <name> --email <you>`. The lines SHALL name no secret.

#### Scenario: Created from the template

- **GIVEN** `public_domain` is `example.com`, and `media` is the only registered stack
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo docker up infra`, and `https://dockflare.example.com`
- **AND** an `info` line names `holo docker access dockflare --email`

### Requirement: Next steps after a Caddy template

After it creates a service from the Caddy template, holo SHALL log `info` lines with the next steps: allow TCP 80, TCP 443, and UDP 443 to this host, create `${HOLO_DATA_DIR}/<name>` owned by `uid:gid` before the first `holo docker up`, set `public_ip` and give the token `Zone: DNS: Edit` so that `up` creates the DNS records, or else create DNS-only records by hand, run `holo docker up infra`, and give services the labels `holo.ingress: direct` and `holo.port`.

#### Scenario: Created from the template

- **GIVEN** `media` is the only registered stack
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** stderr holds `info` lines that name TCP 80, TCP 443, UDP 443, `install -d -o`, `public_ip`, `Zone: DNS: Edit`, a DNS-only record, `holo docker up infra`, and `holo.ingress: direct`

## ADDED Requirements

### Requirement: Infra templates

`dockflare`, `caddy` and `autoheal` SHALL be infra templates: each runs once per host and serves every stack. `holo docker new [infra/]<name> --template <infra template>` SHALL create the service in the registered stack `infra`. holo SHALL refuse another stack in the address, with a hint to leave it out. It SHALL refuse the template while a service of any registered stack, enabled or disabled, comes from it, and name that service. Each refusal SHALL create nothing.

#### Scenario: Infra template without a stack

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates `core/caddy/compose.yml` in `infra`

#### Scenario: Infra named in the address

- **GIVEN** the stack `infra` is registered
- **WHEN** the user runs `holo docker new infra/caddy --template caddy`
- **THEN** holo creates `core/caddy/compose.yml` in `infra`

#### Scenario: Another stack in the address

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new media/caddy --template caddy`
- **THEN** holo fails with an error that names the infra stack and `holo docker new caddy --template caddy`, and creates nothing

#### Scenario: Second service from a template

- **GIVEN** the registered stack `base` has the service `core/dockflare` from the `dockflare` template, enabled or disabled
- **WHEN** the user runs `holo docker new tunnel --template dockflare`
- **THEN** holo fails with an error that names `base/core/dockflare`, and creates nothing

#### Scenario: Other templates stay free

- **GIVEN** the registered stack `infra` has `core/dockflare` from the `dockflare` template
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates `core/caddy/compose.yml` in `infra`

### Requirement: Infra stack made on demand

When `infra` is not registered, `holo docker new` with an infra template SHALL create `<stacks_dir>/infra` with empty `core/` and `app/` folders and register it, as `holo stack new infra` does, only after every other check passed, and log that. When that folder exists, holo SHALL fail with a hint to run `holo stack add infra`. The other errors of `holo stack new` SHALL apply. Each failure SHALL create nothing. A registered `infra` SHALL be used wherever its folder is.

#### Scenario: First infra template

- **GIVEN** `stacks_dir` is `/home/user/holo`, and only `media` is registered
- **WHEN** the user runs `holo docker new autoheal --template autoheal`
- **THEN** holo creates `/home/user/holo/infra` with `core/` and `app/`, registers it as `infra`, logs that, and creates `core/autoheal/compose.yml` in it

#### Scenario: Folder already there

- **GIVEN** `infra` is not registered and `<stacks_dir>/infra` exists
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo fails with an error that names `holo stack add infra`, and creates and registers nothing

#### Scenario: A check fails first

- **GIVEN** `infra` is not registered
- **WHEN** the user runs `holo docker new Caddy --template caddy`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates no stack

#### Scenario: Infra registered elsewhere

- **GIVEN** the stack `infra` is registered at `/srv/infra`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo creates `/srv/infra/core/caddy/compose.yml`
