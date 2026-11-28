## MODIFIED Requirements

### Requirement: GHCR login

When `GHCR_TOKEN` is set in the environment, with `holo env` or in the stack's `.env`, `up` SHALL run `docker login ghcr.io -u <user> --password-stdin` with the token on stdin, never as an argument. For `GHCR_TOKEN` and `GHCR_USER`, holo SHALL take the first non-empty value from the environment, then `holo env`, then `.env`. Without `GHCR_USER`, the user SHALL be the current OS user, and if that is unknown holo SHALL fail. Without a token, holo SHALL skip the login.

#### Scenario: Token in the stack's .env

- **GIVEN** the stack's `.env` holds `GHCR_USER=someone` and `GHCR_TOKEN=<token>`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the token on stdin
- **AND** the token appears in no argument, log line, or error

#### Scenario: Token stored with holo env

- **GIVEN** `holo env set GHCR_TOKEN <token>` and `holo env set GHCR_USER someone` ran, and the stack's `.env` holds another `GHCR_TOKEN`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the stored token on stdin

## ADDED Requirements

### Requirement: Variables set in two places

`holo docker up` and `holo docker config` SHALL warn once for each variable that `holo env` stores and the stack's `.env` also sets, saying that `docker compose` uses the `holo env` value. The warning SHALL name the variable and the `.env` file, and SHALL show neither value. The command SHALL keep going.

#### Scenario: Token in both places

- **GIVEN** `holo env` stores `TUNNEL_TOKEN` and the stack's `.env` sets `TUNNEL_TOKEN`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that `TUNNEL_TOKEN` is set by `holo env` and in `.env`, and that `holo env` wins
- **AND** neither value appears in the output
