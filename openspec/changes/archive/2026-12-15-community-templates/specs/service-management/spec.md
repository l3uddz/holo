## MODIFIED Requirements

### Requirement: Template option

`holo docker new [<stack>/]<name> --template <template>` SHALL create `<name>/compose.yml` from a built-in template (`dockflare`, `caddy` or `autoheal`), with the stack and name checks of `--image` but at most 50 characters, or from a template of a repository. An infra template goes to `infra`. holo SHALL need exactly one of `--image` and `--template`, and refuse `--template` with `--image` or a route option, and an unknown template. Each refusal SHALL create nothing.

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

- **GIVEN** one stack is registered, and no repository in `template_repos` has `traefik`
- **WHEN** the user runs `holo docker new proxy --template traefik`
- **THEN** holo fails with an error that no template is called `traefik` and that points to `holo docker templates`, and creates nothing

#### Scenario: Malformed template

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new proxy --template ../traefik`
- **THEN** holo fails with an error that says which two forms `--template` takes, sends no request, and creates nothing

#### Scenario: Template name too long for its helper names

- **WHEN** the user runs `holo docker new` with a name of 51 characters and `--template caddy`
- **THEN** holo fails with an error that the name needs 2 to 50 characters, because the template's helper names, such as `<name>-socket-proxy`, add a suffix to it, and creates nothing

### Requirement: Managed template files

A file from a built-in template SHALL begin with the line `# holo-template: template=<template> version=<n> service=<name> sha256=<hex>`, then an LF. `<n>` is the template's version in this holo, and `<hex>` is the lowercase SHA-256 of every byte after that LF. The next line SHALL say that holo manages the file, that its header decides how holo renders it, and that changes belong in `compose.local.yml`. Files from `--image` SHALL get no header.

#### Scenario: Header of a new Dockflare service

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** the first line of `dockflare/compose.yml` is `# holo-template: template=dockflare version=<n> service=dockflare sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: No header for an image

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new whoami --image traefik/whoami:v1.10`
- **THEN** `whoami/compose.yml` does not start with `# holo-template:`

### Requirement: Recognizing managed files

holo SHALL treat a file as managed only when its first line, of at most 512 bytes up to an LF and with an optional CR before it, starts with `# holo-template:`. Unless its first field is `repo=`, that line SHALL hold exactly the four fields, in order: a template of 1 to 32 lowercase letters, digits and `-`, a decimal version, a service name that is a lowercase DNS label, and 64 lowercase hex digits. Any other line with the marker is malformed.

#### Scenario: Marker after the first line

- **GIVEN** a `compose.yml` whose second line starts with `# holo-template:`
- **THEN** holo treats the file as not managed

#### Scenario: Invalid service name

- **GIVEN** a managed file whose header holds `service=a$b`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that file with a fixed message that doesn't repeat `a$b`, and leaves it unchanged

### Requirement: Service names on the command line

`enable`, `disable`, `configure`, `override`, `logs`, `restart`, and `exec` SHALL take `<name>` or `<stack>/<name>`, searching the named stack or all registered stacks. Without `--compose-service`, `logs`, `restart`, and `exec` SHALL also match a managed helper container by Compose service name when no folder matches. Invalid forms SHALL name both forms; unknown stacks list registered names; ambiguous names list full ids; missing names point to `holo docker ls` and unread stacks.

#### Scenario: Service in another stack

- **GIVEN** the stacks `base` and `media` are registered, and `media` has `plex`
- **WHEN** the user runs `holo docker disable plex` in any folder
- **THEN** holo disables `plex` in `media`

#### Scenario: Ambiguous name

- **GIVEN** the stacks `base` and `media` both have the service `web`
- **WHEN** the user runs `holo docker enable web`
- **THEN** holo fails with an error that `web` is ambiguous and lists `base/web, media/web`

#### Scenario: Full id

- **GIVEN** the stacks `base` and `media` both have the service `web`
- **WHEN** the user runs `holo docker enable media/web`
- **THEN** holo enables `web` in `media`

#### Scenario: Unknown stack

- **GIVEN** the stacks `base` and `media` are registered
- **WHEN** the user runs `holo docker enable nosuch/plex`
- **THEN** holo fails with an error that no stack is named `nosuch`, lists `base, media`, and changes nothing

#### Scenario: Service behind a missing stack

- **GIVEN** the stacks `base` and `media` are registered, and the directory of `media` is missing
- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo fails with an error that it found no service `plex` and could not read the stack `media`

#### Scenario: Unknown service for an override

- **WHEN** the user runs `holo docker override nosuch --label a=b`
- **THEN** holo fails with an error that points to `holo docker ls`, and writes no file

#### Scenario: Address with a group

- **WHEN** the user runs `holo docker enable media/app/plex`
- **THEN** holo fails with an error that names `<name>` and `<stack>/<name>`, and changes nothing

## ADDED Requirements

### Requirement: Managed files from a repository

A file from a repository template SHALL begin with the line `# holo-template: repo=<owner>/<repo> template=<template> version=<release> service=<name> sha256=<hex>`, then an LF. `<release>` is the release that the text came from, as `MAJOR.MINOR.PATCH`, and `<hex>` is the lowercase SHA-256 of every byte after that LF. holo SHALL recognize the line by the same rules as for a built-in template, with these five fields in order. Such a file SHALL never count as one from a built-in template.

#### Scenario: Header of a service from a repository

- **GIVEN** the stack `media` is registered, and release `v1.4.0` of `l3uddz/holo-templates` has the template `plex`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** the first line of `plex/compose.yml` is `# holo-template: repo=l3uddz/holo-templates template=plex version=1.4.0 service=plex sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: Built-in name with a repository

- **GIVEN** a `compose.yml` in the stack `media` whose valid first line holds `repo=example/templates template=caddy`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo does not treat the service as an infra template, and deploys the stack

#### Scenario: Wrong version form

- **GIVEN** a first line with `repo=example/templates` and `version=7`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that file with the fixed message for a malformed header, and leaves it unchanged
