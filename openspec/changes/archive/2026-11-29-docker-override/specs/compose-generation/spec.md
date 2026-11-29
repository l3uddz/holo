## MODIFIED Requirements

### Requirement: Local override file

When an enabled service's directory holds a regular file named `compose.local.yml`, holo SHALL include it after the service's `compose.yml`, as one include entry with a `path` list of both files. Compose then merges the override into the service with its normal rules. A symbolic link to a regular file SHALL count as that file. A `compose.local.yml` that is a directory, a dangling link, or another non-regular entry SHALL NOT be included.

#### Scenario: Service with a local override

- **GIVEN** the enabled services `core/redis` and `app/web`, where `app/web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo docker config`
- **THEN** the include section of `compose.auto.yml` is:

  ```yaml
  include:
    - ./core/redis/compose.yml
    - path:
        - "./app/web/compose.yml"
        - "./app/web/compose.local.yml"
  ```

#### Scenario: Paths with special characters

- **GIVEN** an enabled service directory `app/web #2` with a `compose.local.yml`
- **WHEN** Compose reads the generated files
- **THEN** both paths in its `path` list are quoted, with `$` written as `$$`, so Compose reads the directory name unchanged

#### Scenario: Override changes the service

- **GIVEN** `app/web/compose.yml` sets the label `tier: shared`, and `app/web/compose.local.yml` sets `labels: !reset {}`
- **WHEN** Compose reads the generated files
- **THEN** the `web` service has none of the labels from `compose.yml`, while holo's own labels from `compose.auto.labels.yml` still apply

#### Scenario: Relative paths in the override

- **GIVEN** `app/web/compose.local.yml` bind-mounts `./site`
- **WHEN** Compose reads the generated files
- **THEN** the bind source is `app/web/site` in the stack, the same directory that relative paths in `app/web/compose.yml` use

#### Scenario: Disabled service with a local override

- **GIVEN** `app/web` holds `compose.local.yml` and a `.disabled` file
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes neither of its files

#### Scenario: Symlinked override

- **GIVEN** `app/web/compose.local.yml` is a symbolic link to a regular file elsewhere in the stack
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes the link after `app/web/compose.yml`

#### Scenario: Override that is a directory

- **GIVEN** `app/web/compose.local.yml` is a directory
- **WHEN** holo generates the file
- **THEN** `compose.auto.yml` includes `app/web` as `- ./app/web/compose.yml`

#### Scenario: Override in the debug log

- **GIVEN** `app/web/compose.local.yml` is a regular file
- **WHEN** the user runs `holo -v docker config`
- **THEN** the debug line that lists the include for `app/web` also names `compose.local.yml`

## ADDED Requirements

### Requirement: Writers of the local override

Generating the Compose files, `up`, `down`, and `config` SHALL never write or change `compose.local.yml`. Only `holo docker override` SHALL write it, when the user runs that command.

#### Scenario: Deploy leaves the override alone

- **GIVEN** `app/web/compose.local.yml` exists
- **WHEN** the user runs `holo docker up`
- **THEN** the file holds the same bytes, owner, and mode as before
