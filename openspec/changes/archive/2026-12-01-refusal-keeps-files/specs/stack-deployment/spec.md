## ADDED Requirements

### Requirement: Generated files after a refused project

When the project folder check of `up` or `down` refuses the stack, the stack's generated files (`compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml`) SHALL be as they were before the command. holo SHALL put back each file it changed and remove each file it created. When holo can't put a file back, it SHALL warn and still fail with the refusal.

#### Scenario: A refusal leaves the generated files

- **GIVEN** the stack folder holds `compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml`, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and the three files hold the same bytes as before

#### Scenario: A refusal leaves no new generated file

- **GIVEN** the stack folder holds no generated file, and a container of the project comes from another folder
- **WHEN** the user runs `holo docker up` or `holo docker down`
- **THEN** holo fails, and the stack folder still holds no generated file
