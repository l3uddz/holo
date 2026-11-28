# Spec Delta

## MODIFIED Requirements

### Requirement: Compose invocation

holo SHALL run every Compose command from the stack root as `docker compose [-f compose.yml] -f compose.auto.yml [-f compose.auto.labels.yml] [-f compose.auto.ingress.yml] <args>`. It SHALL add `-f compose.yml` only when the stack root has a base `compose.yml`, and each generated `-f` file only when that file exists. The Compose project name therefore stays the name of the stack directory.

#### Scenario: Stack with a base file

- **GIVEN** the stack root has a `compose.yml`
- **WHEN** holo runs a Compose command
- **THEN** the command starts with `docker compose -f compose.yml -f compose.auto.yml`

#### Scenario: Stack with tunnel routes

- **GIVEN** holo wrote `compose.auto.labels.yml` and `compose.auto.ingress.yml`
- **WHEN** holo runs `docker compose pull`
- **THEN** the command is `docker compose -f compose.auto.yml -f compose.auto.labels.yml -f compose.auto.ingress.yml pull`
