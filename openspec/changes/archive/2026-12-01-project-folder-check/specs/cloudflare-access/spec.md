## MODIFIED Requirements

### Requirement: Resolved labels

Before the deployment, holo SHALL resolve the Compose configuration, without showing it, and check that:

- the service's `dockflare.*` labels are exactly the template's, with the five route labels applied;
- no other service routes to the UI;
- the service publishes port 5000 only on `127.0.0.1`;
- no container of another folder uses the stack's Compose project, as `holo docker up` checks.

Otherwise holo SHALL restore `compose.local.yml`, fail naming what differs, and start nothing.

#### Scenario: Extra route from the stack file

- **GIVEN** the stack's own `compose.yml` adds `dockflare.0.hostname: admin.example.com` to the `dockflare` service
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that names `dockflare.0.hostname`, and runs no `docker compose up`

#### Scenario: Project of another folder

- **GIVEN** a container of the stack's Compose project has the label of another folder
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that names that folder and says that holo started nothing, restores `compose.local.yml`, and runs no `docker compose up` and no `docker stop`
