## MODIFIED Requirements

### Requirement: Scope of an unset

`--unset-label` and `--unset-env` SHALL remove only the entry in `compose.local.yml`. A label or variable that the service's `compose.yml` sets SHALL stay. When the key is not in `compose.local.yml`, holo SHALL log that it is not set there and change nothing for it. When a removal leaves `labels` or `environment` empty, holo SHALL remove that key too, then the service when nothing is left under it, then `services` when nothing is left under it.

#### Scenario: Key from compose.yml

- **GIVEN** `app/web/compose.yml` sets the label `holo.ingress` and `compose.local.yml` does not
- **WHEN** the user runs `holo docker override web --unset-label holo.ingress`
- **THEN** holo logs that `holo.ingress` is not set in `compose.local.yml`, writes no file, and exits with code 0
- **AND** the deployed service keeps the label from `compose.yml`

#### Scenario: Last label removed

- **GIVEN** `compose.local.yml` sets the label `a` under `labels`, and the variable `TZ` under `environment`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** the file no longer holds the `labels` key, and still holds the service `web` with its `environment`

#### Scenario: Last entry of a helper service

- **GIVEN** `core/dockflare/compose.local.yml` sets a label of `dockflare` and only the label `autoheal` of `dockflare-redis`
- **WHEN** the user runs `holo docker override dockflare --compose-service dockflare-redis --unset-label autoheal`
- **THEN** the file no longer names `dockflare-redis`, and keeps the label of `dockflare`

#### Scenario: A comment keeps the service

- **GIVEN** `compose.local.yml` holds a comment under the service `web`, and only the label `a`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** the file keeps the service `web` and its comment

## ADDED Requirements

### Requirement: Override file left empty

When an unset leaves nothing but blank lines in `compose.local.yml`, holo SHALL delete the file, log `removed <path>: nothing was left in it`, and still log the hint to run `holo docker up`. When the check after the edit fails, holo SHALL create the file again with its old contents, unless another file appeared at its path meanwhile.

#### Scenario: Override removed in full

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web --label a=1`, then `holo docker override web --unset-label a`
- **THEN** `app/web/compose.local.yml` no longer exists, and holo logs that it removed it and that `holo docker up` applies the change

#### Scenario: Check fails after the delete

- **GIVEN** `compose.local.yml` sets only the label `a` of `web`, and the stack's check fails without the file
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails, and `compose.local.yml` exists again with its old contents
