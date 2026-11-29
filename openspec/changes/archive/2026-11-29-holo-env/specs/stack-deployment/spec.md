## MODIFIED Requirements

### Requirement: GHCR login

When `GHCR_TOKEN` is set in the environment, with `holo env` or in the stack's `.env`, `up` SHALL run `docker login ghcr.io -u <user> --password-stdin` with the token on stdin. For both names, holo SHALL take the first non-empty value from the environment, then `holo env`, then `.env`. Without `GHCR_USER`, the user SHALL be the current OS user; if that is unknown, holo SHALL fail. Logs and errors SHALL show the user masked. Without a token, holo SHALL skip the login.

#### Scenario: Token in the stack's .env

- **GIVEN** the stack's `.env` holds `GHCR_USER=someone` and `GHCR_TOKEN=<token>`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the token on stdin
- **AND** the token appears in no argument, log line, or error
- **AND** holo logs the user masked, as `logging in to ghcr.io as ********`

#### Scenario: Token stored with holo env

- **GIVEN** `holo env set GHCR_TOKEN <token>` and `holo env set GHCR_USER someone` ran, and the stack's `.env` holds another `GHCR_TOKEN`
- **WHEN** the user runs `holo docker up`
- **THEN** holo runs `docker login ghcr.io -u someone --password-stdin` with the stored token on stdin

## ADDED Requirements

### Requirement: Variables set in two places

`holo docker up` and `holo docker config` SHALL warn once for each variable that `holo env` stores and the stack's `.env` also sets. The warning SHALL name the variable, the `.env` file, and the source `docker compose` uses: the environment when it sets the name, else `holo env`. It SHALL show no value. `config` SHALL read `.env` only when variables are stored, and only warn when it cannot read it.

#### Scenario: Token in both places

- **GIVEN** `holo env` stores `TUNNEL_TOKEN` and the stack's `.env` sets `TUNNEL_TOKEN`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that `TUNNEL_TOKEN` is set by `holo env` and in `.env`, and that `holo env` wins
- **AND** neither value appears in the output

#### Scenario: The environment also sets it

- **GIVEN** the same variables, and `TUNNEL_TOKEN=other` in holo's environment
- **WHEN** the user runs `holo docker config`
- **THEN** the warning says that the environment's value wins

#### Scenario: Down reads no .env

- **WHEN** the user runs `holo docker down`
- **THEN** holo neither reads the stack's `.env` nor warns about it
