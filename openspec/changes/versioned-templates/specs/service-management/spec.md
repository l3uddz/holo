## ADDED Requirements

### Requirement: Managed template files

A file that `holo docker new --template` creates SHALL begin with the line `# holo-template: template=<template> version=<n> service=<name> sha256=<hex>`. `<n>` is the template's version in this holo, and `<hex>` is the lowercase SHA-256 of every byte after that line. The next line SHALL say that holo manages the file and that changes belong in `compose.local.yml` next to it. Files from `--image` SHALL get no header.

#### Scenario: Header of a new Dockflare service

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** the first line of `core/dockflare/compose.yml` is `# holo-template: template=dockflare version=<n> service=dockflare sha256=<hex>`, and `<hex>` matches the rest of the file

#### Scenario: No header for an image

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** `app/whoami/compose.yml` does not start with `# holo-template:`
