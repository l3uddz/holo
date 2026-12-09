## ADDED Requirements

### Requirement: Safe writes of generated Compose files

When holo writes a generated Compose file (`.compose.auto.labels.yml`, `.compose.auto.networks.yml`, or `.compose.auto.ingress.yml`), it SHALL write to a new unique temporary file next to the target without opening an existing file or following a symbolic link, and then rename it into place. No temporary file SHALL remain after a write or after a failed write.

#### Scenario: Link at the former temporary path

- **GIVEN** a stack root holds a symbolic link named `..compose.auto.labels.yml.tmp` pointing to another file
- **WHEN** holo generates `.compose.auto.labels.yml`
- **THEN** holo writes `.compose.auto.labels.yml` through a unique temporary file, leaves the linked file unchanged, and leaves no temporary file behind

#### Scenario: Unwritable stack root

- **GIVEN** a stack root where holo cannot create or replace a generated file
- **WHEN** holo writes a generated Compose file
- **THEN** the command fails and leaves no leftover temporary file in the stack root
