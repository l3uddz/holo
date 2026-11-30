## MODIFIED Requirements

### Requirement: Stop on a failed run

Once the deployment has started, any failure, a time-out included, SHALL make holo stop, restore, and fail:

- **Stop:** `docker stop` each running container of the service in the resolved Compose project, found by their Compose labels, then check that none runs.
- **Restore:** put back `compose.local.yml` as it was, only if it still holds what this run wrote.

The error SHALL give the cause and each step's result, and say the UI is stopped only when that was confirmed.

#### Scenario: UI without a login

- **GIVEN** `https://dockflare.example.com/` answers 200 after the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo stops the `dockflare` container by its ID, restores `compose.local.yml`, and fails with an error that the UI is stopped

#### Scenario: Project named in the Compose file

- **GIVEN** the stack's `compose.yml` sets `name: edge`, and the route answers 200 after the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo looks for the containers of the project `edge`, and stops them

#### Scenario: Deployment fails after it started containers

- **GIVEN** `docker compose up -d` fails during the deployment, after it started the container
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo stops the container, restores `compose.local.yml`, and fails

#### Scenario: Stop that fails

- **GIVEN** `docker stop` fails after a failed login check
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that the UI may still be running, and names `docker stop dockflare`

#### Scenario: File changed during the run

- **GIVEN** another command changed `compose.local.yml` after holo wrote it
- **WHEN** a check fails
- **THEN** holo leaves the file as it is, and the error says that it did not restore it

