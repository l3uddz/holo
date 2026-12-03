## MODIFIED Requirements

### Requirement: Template option

`holo docker new [<stack>/]<name> --template <template>` SHALL create `<name>/compose.yml` from that built-in template, with the stack and name checks of `--image` but at most 50 characters; an infra template goes to `infra`. The templates are `dockflare`, `caddy` and `autoheal`. holo SHALL need exactly one of `--image` and `--template`, and refuse `--template` with `--image` or a route option, and an unknown template with an error that lists the known ones. Each refusal SHALL create nothing.

#### Scenario: New service from a built-in template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** holo creates `dockflare/compose.yml` from the Dockflare template, in the stack `infra`
- **AND** `holo docker ls infra` shows `enabled   dockflare`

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

#### Scenario: Template name too long for its helper names

- **WHEN** the user runs `holo docker new` with a name of 51 characters and `--template caddy`
- **THEN** holo fails with an error that the name needs 2 to 50 characters, because the template's helper names, such as `<name>-socket-proxy`, add a suffix to it, and creates nothing

