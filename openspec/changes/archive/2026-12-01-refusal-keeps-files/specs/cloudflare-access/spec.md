## ADDED Requirements

### Requirement: Generated files after a failed check

When a check before the deployment fails, holo SHALL put back the stack's generated files (`compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml`) as they were before the checks, and remove each one it created. It SHALL do this before it restores `compose.local.yml`.

#### Scenario: A failed check puts back the generated files

- **GIVEN** the stack folder holds `compose.auto.yml`, and the stack's own `compose.yml` adds a route label to the `dockflare` service
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails, `compose.auto.yml` holds the same bytes as before, and no `compose.auto.ingress.yml` exists
