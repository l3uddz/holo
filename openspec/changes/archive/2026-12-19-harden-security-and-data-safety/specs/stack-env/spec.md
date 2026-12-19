# Spec Delta

## MODIFIED Requirements

### Requirement: Environment overrides

A non-empty variable in holo's environment SHALL win over the stored variable of the same name: holo SHALL pass the environment's value on, and `get` SHALL print it, including after variables are stored in the same command. `holo env set` and `holo env unset` SHALL save the change and warn when the environment overrides the name.

#### Scenario: One-off value

- **GIVEN** `TUNNEL_TOKEN` is stored
- **WHEN** the user runs `TUNNEL_TOKEN=other holo docker config`
- **THEN** `docker` receives `TUNNEL_TOKEN=other`

#### Scenario: Environment override persists after storing a new variable

- **GIVEN** `APP_TOKEN` is set in the shell environment and not yet in `env.toml`
- **WHEN** a command stores `APP_TOKEN` in `env.toml` and then reads effective variables or exports them
- **THEN** the shell environment value still wins over the newly stored value

### Requirement: Passed to docker and plugins

holo SHALL pass every stored variable with an effective value, next to `HOLO_*` variables, only to `docker compose` commands that interpolate stack configuration and to external plugins. Every other subprocess (including plain `docker` commands in deploy, ops, cleanup, overview, and backups, non-interpolating template checks, and host probes) SHALL receive only `HOLO_*` host preferences and never stored `holo env` variables.

#### Scenario: Compose reads a stored variable

- **GIVEN** `TUNNEL_TOKEN` is stored and a service uses `${TUNNEL_TOKEN}`
- **WHEN** the user runs `holo docker up`
- **THEN** `docker compose` receives `TUNNEL_TOKEN` with the stored value

#### Scenario: Non-interpolating commands do not receive stored secrets

- **GIVEN** `TUNNEL_TOKEN` is stored in `env.toml` and not set in the shell environment
- **WHEN** holo runs `docker compose config --no-interpolate`, plain `docker` commands (`ps`, `logs`, `restart`, `exec`, `network`, `image`, `login`, `inspect`, or a backup helper container), or host probes such as `id`
- **THEN** the spawned subprocess does not receive `TUNNEL_TOKEN` from `env.toml`
