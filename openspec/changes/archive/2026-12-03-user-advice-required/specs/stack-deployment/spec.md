## MODIFIED Requirements

### Requirement: Convention warnings

After it reads the resolved configuration, `holo docker config` and `up` SHALL warn about each service that breaks a convention, and never fail because of one: no `user:`; a writable bind source outside `data_dir` and the stack; a literal `environment` value, map or list, for a key that names a secret; a literal `TZ` or `user:` equal to the preference. A warning SHALL never show a value. The label `holo.check.<check>: "false"` SHALL turn a check off. Managed template services SHALL be skipped.

#### Scenario: Service without user

- **GIVEN** a service `web` whose Compose file sets no `user:`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets no `user:`, names `user: "${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}"`, the form that `holo docker new --image` writes, and the label `holo.check.user: "false"`, and logs `configuration is valid`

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

#### Scenario: Environment as a list

- **GIVEN** a service `web` whose `environment` is the list `["API_KEY=dummy", "TZ=Europe/London"]`, or a map that Compose merges with a `compose.local.yml` into such a list, and `timezone` set to `Europe/London`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets API_KEY to a literal value, and that it writes the host's TZ as a literal

#### Scenario: Lowercase secret key

- **GIVEN** a service `web` with `db_password: pw-s3cret` in its `environment`
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns that service web sets db_password to a literal value and names `holo env set DB_PASSWORD` and `${DB_PASSWORD}`

#### Scenario: Helper container mount

- **GIVEN** the service folder `web` whose `compose.yml` also defines a helper `web-db` with a writable bind mount outside `data_dir` and the stack
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns about the mount of `web-db` and names `${HOLO_DATA_DIR}/<service folder>`, not `${HOLO_DATA_DIR}/web-db`, which no backup covers
