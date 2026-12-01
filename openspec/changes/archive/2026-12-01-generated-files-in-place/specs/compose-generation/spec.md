## MODIFIED Requirements

### Requirement: Compose invocation

holo SHALL run Compose from the stack root. After generation it SHALL use `docker compose [-f compose.yml] -f .compose.auto.yml [-f .compose.auto.labels.yml] [-f .compose.auto.ingress.yml] <args>`. It SHALL pass the base file and labels file when present. It SHALL pass the ingress file only after writing it for the current run.

#### Scenario: Stack with a base file

- **GIVEN** the stack root has a `compose.yml`
- **WHEN** holo runs a Compose command after generation
- **THEN** the command starts with `docker compose -f compose.yml -f .compose.auto.yml`

#### Scenario: Stack with tunnel routes

- **GIVEN** holo wrote `.compose.auto.labels.yml` and `.compose.auto.ingress.yml`
- **WHEN** holo runs `docker compose pull`
- **THEN** the command is `docker compose -f .compose.auto.yml -f .compose.auto.labels.yml -f .compose.auto.ingress.yml pull`

### Requirement: Service listing for labels

holo SHALL keep the old auto and labels files while listing services from a staged auto file. It SHALL list all profiles (`--profile '*'`) and fall back to services active by default on failure. If the list has services, holo SHALL atomically replace the file with labels for those services. If the list is empty or the listing fails, holo SHALL remove the old file. On failure, holo SHALL also log a warning (a debug message in quiet mode) and continue.

#### Scenario: Service behind a profile

- **GIVEN** a service that runs only with the profile `tools`
- **WHEN** holo generates the labels
- **THEN** the labels file labels that service too

#### Scenario: A service was removed

- **GIVEN** the old labels file names a service that the stack no longer defines
- **WHEN** Compose lists the services for labels
- **THEN** the new labels file holds only the services Compose listed, and the new auto file omits the removed service

#### Scenario: No services remain

- **GIVEN** the old labels file exists
- **WHEN** Compose lists no services
- **THEN** holo removes the old labels file

#### Scenario: Interrupted listing

- **GIVEN** the old auto and labels files exist
- **WHEN** a signal stops holo during service listing
- **THEN** both files keep their original bytes

#### Scenario: Services cannot be listed

- **WHEN** both service listings fail
- **THEN** holo warns that it is not labelling containers, removes any old labels file, and runs the command without labels

#### Scenario: Symlinked stack

- **GIVEN** the user is in `prod`, a symlink to a stack directory named `release`
- **WHEN** holo generates the labels
- **THEN** `holo.stack` is `prod`, the same name that Compose gives the project

### Requirement: Safe writes

holo SHALL write `.compose.auto.yml` and `.compose.auto.labels.yml` atomically, through a temporary file and a rename, so Compose never reads a half-written file. A stack directory name that is not UTF-8 SHALL be an error, so two stacks never share a `holo.stack` label.

#### Scenario: Repeated generation

- **WHEN** holo generates the files twice
- **THEN** each file is complete after each run and no temporary file remains

#### Scenario: Publish the generated pair

- **WHEN** service listing finishes
- **THEN** holo replaces or removes the labels file, then immediately renames the staged auto file to `.compose.auto.yml`
- **AND** no Docker command runs between the two updates

#### Scenario: The final auto rename fails

- **WHEN** holo updates the labels file and the final auto rename fails
- **THEN** holo fails the command, attempts to restore the old labels, and removes its staged auto file

#### Scenario: Leftover staged auto file

- **GIVEN** a prior interrupted run left a staged auto file
- **WHEN** holo generates the files
- **THEN** it uses freshly staged content and removes the staged file on completion or on a returned error

## ADDED Requirements

### Requirement: Staged Compose invocation

Both attempts to list services for labels SHALL run as `docker compose [-f compose.yml] -f .compose.auto.next.yml <args>` from the stack root. The staged auto file SHALL sit beside the final auto file so relative paths and the Compose project name resolve as before. Later commands SHALL omit the staged file.

#### Scenario: Staged listing with a base file

- **GIVEN** a stack with `compose.yml` and stale labels and ingress files
- **WHEN** holo lists services for labels
- **THEN** the command starts with `docker compose -f compose.yml -f .compose.auto.next.yml` and uses the stack root as its working directory
