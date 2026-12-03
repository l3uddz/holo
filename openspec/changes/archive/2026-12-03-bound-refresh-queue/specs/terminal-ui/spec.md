## MODIFIED Requirements

### Requirement: Refresh

The screen SHALL reload configuration and refresh every three seconds. It SHALL also refresh when the user presses `r` or an action ends. Each refresh SHALL use one host-wide `docker ps -a` filtered by `label=holo.managed=true`. While another command holds the terminal, at most one refresh SHALL wait, and no further refresh SHALL run.

#### Scenario: Docker unavailable

- **WHEN** Docker fails
- **THEN** the screen still lists facts from files, shows `unknown` for container state and `?` for each stack's container count, and shows `docker unavailable` in the header

#### Scenario: Configuration unavailable

- **WHEN** configuration fails to load during a refresh
- **THEN** the screen keeps the last view and shows the error in the header

#### Scenario: Safe container fields

- **WHEN** a refresh queries Docker
- **THEN** it requests only the stack and Compose service labels, state, status, the holo ingress kind and hostname, and the `dockflare.enable` and `dockflare.hostname` labels
- **AND** it matches the stack label to the registered directory name and ignores containers outside those directories

#### Scenario: Long command in the terminal

- **GIVEN** the user started `holo backup create` from the screen, and the terminal waits for Enter
- **WHEN** a minute passes
- **THEN** no more than two refreshes have run since the command started
