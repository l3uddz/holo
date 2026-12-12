# Spec Delta

## ADDED Requirements

### Requirement: Missing targets of required service files

For an enabled service whose `compose.yml` is a link to a missing target, `holo docker up` and `holo docker config` SHALL exit with 1 and name the link before running Compose or publishing generated files. This check SHALL also run before the empty stack decision. An absent file, a disabled service or a dangling optional `compose.local.yml` SHALL NOT trigger this refusal. It SHALL NOT block `down`.

#### Scenario: A linked service would vanish from the project

- **GIVEN** a stack with a working service and a broken `beta/compose.yml` link
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo reports the link, preserves the existing generated files and runs no Compose command

#### Scenario: Only a broken service remains

- **GIVEN** a marked stack with only a broken `beta/compose.yml` link
- **WHEN** the user runs `holo docker up`
- **THEN** holo reports the broken link and exits with 1

#### Scenario: The user disables the service

- **GIVEN** the same broken link and a `beta/.disabled` file
- **WHEN** the user runs `holo docker up`
- **THEN** holo skips the disabled service as usual

### Requirement: Literal bind paths in convention warnings

When checking writable bind mounts in `holo docker config` and `up`, holo SHALL read each doubled dollar sign in the resolved source as one dollar sign for folder comparisons, socket detection and displayed paths.

#### Scenario: The data folder contains a dollar sign

- **GIVEN** the data folder is `/srv/da$ta` and Compose reports `/srv/da$$ta/web`
- **WHEN** holo checks the mount
- **THEN** holo gives no warning about the mount being outside the data folder

#### Scenario: A mount outside the stack and data folder

- **GIVEN** Compose reports a writable bind source `/other/a$$b` that is not a socket
- **WHEN** holo warns that backup does not cover the mount
- **THEN** the warning names `/other/a$b`
