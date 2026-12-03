## ADDED Requirements

### Requirement: Convention warnings

After it reads the resolved configuration, `holo docker config` and `up` SHALL warn about each service that breaks a convention, and never fail because of one: no `user:`; a writable bind source outside `data_dir` and the stack; a literal value for an `environment` key that names a secret; a literal `TZ` or `user:` equal to the preference. A warning SHALL never show a value. The label `holo.check.<check>: "false"` SHALL turn a check off. Managed template services SHALL be skipped.

#### Scenario: Service without user

- **GIVEN** a service `web` whose Compose file sets no `user:`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets no `user:`, names `user: "${HOLO_UID}:${HOLO_GID}"` and the label `holo.check.user: "false"`, and logs `configuration is valid`

#### Scenario: Secret written as a literal

- **GIVEN** a service `web` with `API_TOKEN: tok-s3cret` in its `environment`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets API_TOKEN to a literal value and names `holo env set API_TOKEN`, and `tok-s3cret` appears nowhere in the output

#### Scenario: Turned off with a label

- **GIVEN** a service `db` that sets no `user:` and has the label `holo.check.user: "false"`
- **WHEN** the user runs `holo docker config`
- **THEN** holo gives no `user:` warning for `db`

#### Scenario: Managed template service

- **GIVEN** the `caddy` service from the `caddy` template, whose socket proxy mounts `/var/run/docker.sock`
- **WHEN** the user runs `holo docker config infra`
- **THEN** holo gives no convention warning for `caddy` or `caddy-socket-proxy`
