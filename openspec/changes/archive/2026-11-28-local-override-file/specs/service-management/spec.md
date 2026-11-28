# Spec Delta

## MODIFIED Requirements

### Requirement: Template guidance

The template SHALL stop Compose with the hint `run holo config set uid <uid>` or `run holo config set gid <gid>` while `uid` or `gid` is unset. Its comments SHALL say that holo adds its labels, its network, and missing bind-mount paths at deploy time, that the file is the user's to edit, and that changes for one host only belong in `compose.local.yml` next to it.

#### Scenario: Preferences not set yet

- **GIVEN** `uid` and `gid` are not set
- **WHEN** the user runs `holo docker config` after `holo docker new`
- **THEN** Compose fails with the hint `run holo config set uid <uid>`

#### Scenario: Pointer to the local override

- **WHEN** the user runs `holo docker new app whoami --image traefik/whoami:v1.10`
- **THEN** the comments in `app/whoami/compose.yml` name `compose.local.yml` as the place for changes on one host
- **AND** holo creates no `compose.local.yml`
