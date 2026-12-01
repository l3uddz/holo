## ADDED Requirements

### Requirement: Generate line

holo SHALL log `generated compose.auto.yml for network <network> with <n> service(s)` as a finished step:
- for `holo docker config`, right after it writes the files;
- for `holo docker up`, once the project folder check passes or holo skips the host checks, and never when the check refuses the stack.

`holo docker down` and `holo docker access` SHALL log the line only at debug level. The `up` inside `holo docker access` logs it like any `up`.

#### Scenario: Refused up

- **GIVEN** a container of the stack's project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails and does not log the generate line

#### Scenario: Down

- **WHEN** the user runs `holo docker down`
- **THEN** holo logs `stack is down` without the generate line
- **AND** with `-v`, holo logs the generate line as a debug line

#### Scenario: Up and config

- **WHEN** the user runs `holo docker up` or `holo docker config` on a stack without a clash
- **THEN** holo logs the generate line
