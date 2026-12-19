# Spec Delta

## ADDED Requirements

### Requirement: Atomic stack registration rollback

If writing `.holo-stack` fails after `holo stack add` updates the configuration registry, holo SHALL roll back the registry entry so no half-registered stack remains in `config.toml`.

#### Scenario: Marker write fails during stack add

- **GIVEN** a directory `/srv/ro-stack` has a service `web` but denies creating `.holo-stack`
- **WHEN** the user runs `holo stack add /srv/ro-stack`
- **THEN** holo fails and removes the newly added entry so `ro-stack` is not left registered in `config.toml`

### Requirement: Locked stack nesting check

`holo stack add` and stack creation SHALL evaluate the stack-nesting check inside the configuration file lock so concurrent registrations cannot create nested stacks.

#### Scenario: Concurrent nested stack registration is prevented under the lock

- **GIVEN** two commands concurrently attempt to register `/srv/outer` and `/srv/outer/inner`
- **WHEN** both acquire the configuration lock in sequence
- **THEN** the second registration sees the first inside the lock and refuses the nested stack
