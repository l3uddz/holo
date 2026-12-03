## MODIFIED Requirements

### Requirement: Old layout refused

holo SHALL refuse a stack whose root has a `core` or `app` folder without its own `compose.yml`, the layout of older holo versions, wherever it opens the stack. A `compose.yml` that is a link SHALL count as the folder's own, also when its target is missing. The error SHALL name the stack's path and say to move each service folder in `core/` and `app/` up one level into the stack root, then remove `core/` and `app/`. holo SHALL change nothing in that stack.

#### Scenario: Up of an old stack

- **GIVEN** the registered stack `media` has `app/plex/compose.yml`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo fails with an error that says to move the service folders in `core/` and `app/` up one level, and runs no `docker` command

#### Scenario: Empty old folders

- **GIVEN** the registered stack `media` has `plex/compose.yml` and an empty `app/` folder
- **WHEN** the user runs `holo docker ls media`
- **THEN** holo fails with the same error

#### Scenario: Service named app

- **GIVEN** the registered stack `media` has `app/compose.yml`
- **WHEN** the user runs `holo docker ls media`
- **THEN** stdout is `enabled   app`

#### Scenario: Register an old stack

- **GIVEN** `/srv/old` has `core/dockflare/compose.yml`
- **WHEN** the user runs `holo stack add /srv/old`
- **THEN** holo fails with the same error, and registers nothing
