## MODIFIED Requirements

### Requirement: Compose invocation

holo SHALL run every Compose command from the stack root as `docker compose [-f compose.yml] -f .compose.auto.yml [-f .compose.auto.labels.yml] [-f .compose.auto.ingress.yml] <args>`. It SHALL add `-f compose.yml` only when the stack root has a base `compose.yml`, and each generated `-f` file only when that file exists. Both attempts to list services for labels SHALL omit `-f .compose.auto.labels.yml`. The Compose project name therefore stays the name of the stack directory.

#### Scenario: Stack with a base file

- **GIVEN** the stack root has a `compose.yml`
- **WHEN** holo runs a Compose command
- **THEN** the command starts with `docker compose -f compose.yml -f .compose.auto.yml`

#### Scenario: Stack with tunnel routes

- **GIVEN** holo wrote `.compose.auto.labels.yml` and `.compose.auto.ingress.yml`
- **WHEN** holo runs `docker compose pull`
- **THEN** the command is `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull`

### Requirement: Labels

When Compose lists one or more services during generation, holo SHALL write `.compose.auto.labels.yml`. That file SHALL give every service that Compose lists the labels `holo.managed: "true"` and `holo.stack: <stack directory name>`, merged with the service's own labels. holo SHALL quote service names and the stack name, and write `$` as `$$`, so Compose never substitutes a variable in them.

#### Scenario: Labels on every service

- **GIVEN** a stack directory named `media` with the service `plex`, whose Compose name is `plex`
- **WHEN** holo generates the files
- **THEN** `.compose.auto.labels.yml` gives `plex` the labels `holo.managed: "true"` and `holo.stack: "media"`
- **AND** `docker ps --filter label=holo.stack=media` finds its container after `up`

#### Scenario: Variable syntax in the stack name

- **GIVEN** a stack directory named `stack${SECRET}`
- **WHEN** holo generates the labels
- **THEN** `holo.stack` holds the directory name exactly, and Compose substitutes nothing

### Requirement: Service listing for labels

holo SHALL keep the old labels file while listing services. It SHALL list all profiles (`--profile '*'`) and fall back to services active by default on failure. If the list has services, holo SHALL atomically replace the file with labels for those services. If the list is empty or the listing fails, holo SHALL remove the old file. On failure, holo SHALL also log a warning (a debug message in quiet mode) and continue.

#### Scenario: Service behind a profile

- **GIVEN** a service that runs only with the profile `tools`
- **WHEN** holo generates the labels
- **THEN** the labels file labels that service too

#### Scenario: A service was removed

- **GIVEN** the old labels file names a service that the stack no longer defines
- **WHEN** Compose lists the services for labels
- **THEN** the new labels file holds only the services Compose listed

#### Scenario: No services remain

- **GIVEN** the old labels file exists
- **WHEN** Compose lists no services
- **THEN** holo removes the old labels file

#### Scenario: Interrupted listing

- **GIVEN** the old labels file exists
- **WHEN** a signal stops holo during service listing
- **THEN** the labels file keeps its original bytes

#### Scenario: Services cannot be listed

- **WHEN** both service listings fail
- **THEN** holo warns that it is not labelling containers, removes any old labels file, and runs the command without labels

#### Scenario: Symlinked stack

- **GIVEN** the user is in `prod`, a symlink to a stack directory named `release`
- **WHEN** holo generates the labels
- **THEN** `holo.stack` is `prod`, the same name that Compose gives the project
