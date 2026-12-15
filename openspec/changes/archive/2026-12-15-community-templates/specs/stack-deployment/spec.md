## MODIFIED Requirements

### Requirement: Convention warnings

With the resolved configuration, `holo docker config` and `up` SHALL warn about each service that breaks a convention, and never fail because of one: no `user:`; a writable non-socket bind source outside `data_dir` and the stack; a literal `environment` value, map or list, for a key that names a secret; a literal `TZ` or `user:` equal to the preference. A warning SHALL never show a value. `holo.check.<check>: "false"` SHALL turn a check off. Services from built-in templates SHALL be skipped.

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

#### Scenario: Socket mount

- **GIVEN** a service `web` with a writable bind mount whose source holo reads as a Unix socket on the host, such as the Docker socket `/var/run/docker.sock`
- **WHEN** the user runs `holo docker config`
- **THEN** holo does not warn about the mount, because a socket holds no data to back up

#### Scenario: Socket that holo cannot identify

- **GIVEN** a service `web` with a writable bind mount whose source holo cannot read as a socket, because the path is missing or its metadata cannot be read
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns about the mount as for any other source outside `data_dir` and the stack

#### Scenario: Helper container mount

- **GIVEN** the service folder `web` whose `compose.yml` also defines a helper `web-db` with a writable bind mount outside `data_dir` and the stack
- **WHEN** the user runs `holo docker config`
- **THEN** holo warns about the mount of `web-db` and names `${HOLO_DATA_DIR}/<service folder>`, not `${HOLO_DATA_DIR}/web-db`, which no backup covers

#### Scenario: Service from a repository template

- **GIVEN** `plex/compose.yml` comes from a repository template, sets no `user:`, and has no `holo.check.user` label
- **WHEN** the user runs `holo docker config media`
- **THEN** holo warns that the service plex sets no `user:`

### Requirement: Warn inside another checkout of a stack's repository

`holo docker new`, `configure`, `override`, `config`, `up` and `down` SHALL warn when the current folder is in another work tree of a registered stack's git repository, such as one made with `git worktree add`. The warning SHALL name the stack, the top folder of the current work tree, and the top folder that holo acts on. holo SHALL warn once for each such top folder, before it acts, and SHALL change neither what it acts on nor its exit code.

#### Scenario: Worktree of the stacks repository

- **GIVEN** the stack `media` registered at `/srv/stacks/media` in a git repository whose top is `/srv/stacks`, and a worktree of that repository at `/work/stacks-feature`
- **WHEN** the user runs `holo docker config media` from `/work/stacks-feature`
- **THEN** holo warns that `/work/stacks-feature` is another checkout of the repository of stack `media` and that holo acts on `/srv/stacks`, then checks `/srv/stacks/media` as without the warning, and exits with 0

#### Scenario: Inside the registered checkout

- **GIVEN** the same stack
- **WHEN** the user runs `holo docker up media` from `/srv/stacks`
- **THEN** holo prints no checkout warning

#### Scenario: No git or an unrelated repository

- **GIVEN** the same stack, and a current folder outside every git work tree, in another git repository, or on a host without `git`
- **WHEN** the user runs `holo docker down media`
- **THEN** holo prints no checkout warning
