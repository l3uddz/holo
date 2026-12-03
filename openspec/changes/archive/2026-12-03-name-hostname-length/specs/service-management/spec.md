## MODIFIED Requirements

### Requirement: Create a service from an image

`holo docker new [<stack>/]<name> --image <image>` SHALL create `<name>/compose.yml` in that registered stack from holo's template, and log its path. Without `<stack>/`, holo SHALL use the only registered stack other than `infra`, and fail otherwise with the stacks to choose from. The name SHALL be a lowercase DNS label of 2 to 55 characters but not `core` or `app`. holo SHALL refuse a name that a directory of that stack, or a service of another stack, already has, and never overwrite a file.

#### Scenario: New app service

- **GIVEN** the only registered stack is `media`
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** holo creates `whoami/compose.yml` in `media` with `image: "traefik/whoami:v1.10"`
- **AND** `holo docker ls` shows `enabled   whoami`

#### Scenario: Stack named in the address

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker new media/plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

#### Scenario: Several stacks and none named

- **GIVEN** the stacks `base`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo docker new <stack>/plex` and the stacks `base, media`, and creates nothing

#### Scenario: Infra left out

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo creates `plex/compose.yml` in `media`

#### Scenario: Only infra registered

- **GIVEN** `infra` is the only registered stack
- **WHEN** the user runs `holo docker new plex --image example/plex`
- **THEN** holo fails with an error that names `holo stack new <name>` and `holo docker new infra/plex`, and creates nothing

#### Scenario: App in infra by name

- **GIVEN** the stack `infra` is registered
- **WHEN** the user runs `holo docker new infra/tool --image example/tool`
- **THEN** holo creates `tool/compose.yml` in `infra`

#### Scenario: Core service

- **WHEN** the user runs `holo docker new media/db --core --image postgres:17`
- **THEN** holo fails with a usage error that `--core` is not an option, and creates nothing

#### Scenario: Group in the address

- **WHEN** the user runs `holo docker new media/app/db --image postgres:17`
- **THEN** holo fails with an error that names `<name>` and `<stack>/<name>`, and creates nothing

#### Scenario: Name used in the same stack

- **GIVEN** the folder `web` exists in `media`, with or without its `compose.yml`
- **WHEN** the user runs `holo docker new media/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists, and creates nothing

#### Scenario: Name used in another registered stack

- **GIVEN** the registered stack `media` has the service `web`
- **WHEN** the user runs `holo docker new base/web --image nginx:1.27`
- **THEN** holo fails with an error that `web` already exists in the stack `media`, because stacks share their networks, and creates nothing

#### Scenario: Name that is not a hostname label

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web_ui --image nginx:1.27`, or uses the name `web-`
- **THEN** holo fails with an error that the name must be a lowercase DNS label, and creates nothing

#### Scenario: Name of one character

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new x --image redis:7`
- **THEN** holo fails with an error that the name needs 2 to 55 characters, and creates nothing

#### Scenario: Name too long for its hostname

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new` with a name of 56 characters and `--image redis:7`
- **THEN** holo fails with an error that the name needs 2 to 55 characters, because Docker refuses the hostname `<name>.internal` over 64 bytes, and creates nothing

#### Scenario: Name of an old group folder

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new app --image nginx:1.27`, or uses the name `core`
- **THEN** holo fails with an error that the name is reserved because older holo versions used these folders, and creates nothing

#### Scenario: Name of a template's helper service

- **GIVEN** `infra` holds the service `autoheal` from the `autoheal` template, enabled or disabled
- **WHEN** the user runs `holo docker new infra/autoheal-socket-proxy --image redis:7`
- **THEN** holo fails with an error that the `autoheal` service defines a Compose service of that name, and creates nothing

#### Scenario: Template whose helper name is in use

- **GIVEN** `infra` holds the service `caddy-socket-proxy`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo fails with an error that the `caddy` template defines the Compose service `caddy-socket-proxy`, which the stack already uses, and creates nothing

#### Scenario: Renamed folder of a template service

- **GIVEN** `infra` holds the folder `watchdog`, whose `compose.yml` the `autoheal` template made for the service `watch`
- **WHEN** the user runs `holo docker new infra/watch-socket-proxy --image redis:7`, or `holo docker new infra/watch --image redis:7`
- **THEN** holo fails with an error that the `autoheal` service `watchdog` defines a Compose service of that name, and creates nothing

#### Scenario: Empty mount point

- **GIVEN** the registered stack `media` is an empty folder, as an unmounted filesystem leaves it
- **WHEN** the user runs `holo docker new media/redis --image redis:7`
- **THEN** holo fails with an error that `media` is not a stack, which says to mount it or run `holo stack rm media`, and creates nothing
