## MODIFIED Requirements

### Requirement: Remove former generated files

When it generates a stack's Compose files, holo SHALL remove regular files named `compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml` from that stack root. It SHALL leave other entries in place, including directories and symbolic links with those names. For each file it removes, holo SHALL log `removed <former name>: holo now writes <new name>`, once a refusal can no longer put the file back.

#### Scenario: Migrate a stack on generation

- **GIVEN** the stack root holds regular files under the three former names
- **WHEN** the user runs `holo docker up`, `holo docker down` or `holo docker config` and generation succeeds
- **THEN** holo removes those files and passes only the new generated names to Compose
- **AND** it logs one line for each removed file, such as `removed compose.auto.yml: holo now writes .compose.auto.yml`

#### Scenario: Nothing left to migrate

- **GIVEN** the stack root holds no file under a former name
- **WHEN** holo generates the stack's Compose files
- **THEN** holo logs no removal line

#### Scenario: Refused command

- **GIVEN** the project folder check of `up` or `down` refuses the stack
- **WHEN** holo puts the former files back
- **THEN** holo logs no removal line

#### Scenario: Keep other stack entries

- **GIVEN** the stack root holds a directory named `compose.auto.yml`, a symbolic link named `compose.auto.labels.yml` and a regular file named `compose.auto.extra.yml`
- **WHEN** holo generates the stack's Compose files
- **THEN** those three entries remain
