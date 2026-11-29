## MODIFIED Requirements

### Requirement: Check only

With `--check`, holo SHALL run only the read-only checks and log the changes it would make. When the local labels already are the ones it would write, with the route on, it SHALL also run the login and application checks. The route is on unless `compose.local.yml` sets `dockflare.enable` to `false`; another value than `true` or `false` SHALL be an error. It SHALL log `verified` only when they pass, else `not verified`. It SHALL change nothing, and exit 0 when every check it ran passes.

#### Scenario: Route not on yet

- **GIVEN** the checks pass, `compose.local.yml` does not exist, and stdin is not a terminal
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs the changes it would make and `not verified`, asks nothing, changes nothing, and exits 0

#### Scenario: Route turned off

- **GIVEN** the checks pass, and `compose.local.yml` sets `dockflare.enable` to `false`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs `not verified: the route is off`, runs no `docker` command, and exits 0

#### Scenario: Failed check without a stop

- **GIVEN** the route is on with the labels holo would write, and `https://dockflare.example.com/` answers 200
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names `docker stop dockflare`, and runs no `docker` command
