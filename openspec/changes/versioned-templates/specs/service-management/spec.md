## ADDED Requirements

### Requirement: Managed template files

A file from `holo docker new --template` SHALL begin with the line `# holo-template: template=<template> version=<n> service=<name> sha256=<hex>`, then an LF. `<n>` is the template's version in this holo, and `<hex>` is the lowercase SHA-256 of every byte after that LF. The next line SHALL say that holo manages the file, that its header decides how holo renders it, and that changes belong in `compose.local.yml`. Files from `--image` SHALL get no header.

#### Scenario: Header of a new Dockflare service

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** the first line of `core/dockflare/compose.yml` is `# holo-template: template=dockflare version=<n> service=dockflare sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: No header for an image

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** `app/whoami/compose.yml` does not start with `# holo-template:`

### Requirement: Recognizing managed files

holo SHALL treat a file as managed only when its first line, of at most 512 bytes up to an LF and with an optional CR before it, starts with `# holo-template:`. That line SHALL hold exactly the four fields, in order: a template of 1 to 32 lowercase letters, digits and `-`, a decimal version, a service name that is a lowercase DNS label, and 64 lowercase hex digits. Any other line with the marker is malformed.

#### Scenario: Marker after the first line

- **GIVEN** a `compose.yml` whose second line starts with `# holo-template:`
- **THEN** holo treats the file as not managed

#### Scenario: Invalid service name

- **GIVEN** a managed file whose header holds `service=a$b`
- **WHEN** the user runs `holo update`
- **THEN** holo fails for that file with a fixed message that doesn't repeat `a$b`, and leaves it unchanged
