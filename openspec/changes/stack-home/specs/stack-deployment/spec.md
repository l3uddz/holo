# Spec Delta

## ADDED Requirements

### Requirement: Up on a stack with no services

When a stack has no service directory and no base `compose.yml`, such as a new stack from `holo stack new`, `holo docker up` SHALL log a `note` line that the stack has no services yet, run no `docker` command, and exit with success. With `--all`, holo SHALL then go on with the next stack. A stack whose services are all disabled SHALL deploy as before.

#### Scenario: Up on a new stack

- **GIVEN** the registered stack `media` has empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker up --stack media`
- **THEN** holo logs that `media` has no services yet, runs no `docker` command, and exits with success

#### Scenario: Up on every stack with a new one

- **GIVEN** the registered stacks `edge`, with a service, and `media`, with empty `core/` and `app/` folders
- **WHEN** the user runs `holo docker up --all`
- **THEN** holo deploys `edge`, notes that `media` has no services yet, and exits with success
