## ADDED Requirements

### Requirement: Healthchecks of the Dockflare template

The Dockflare template SHALL give each service a healthcheck that runs in the service's own image: `<name>` fetches `http://127.0.0.1:5000/ping` with `wget`, `<name>-redis` expects `PONG` from `redis-cli ping`, and `<name>-cloudflared` runs `cloudflared tunnel --metrics 127.0.0.1:20241 ready`, which needs a connection to Cloudflare's edge. cloudflared SHALL run with `--metrics 127.0.0.1:20241`.

#### Scenario: Dockflare stack is healthy

- **GIVEN** a stack with a service from the Dockflare template, deployed with its tunnel connected
- **WHEN** the start period has passed
- **THEN** `docker ps` shows `<name>`, `<name>-redis`, `<name>-cloudflared` and `<name>-socket-proxy` as `healthy`

### Requirement: Healthchecks of the socket proxies

Each socket proxy of the built-in templates SHALL run with `-allowhealthcheck`, and SHALL have the healthcheck `/healthcheck`, the image's own binary, which passes only while the proxy can open the Docker socket. Its health endpoint SHALL listen on `127.0.0.1:55555` inside the container only, and its allow-list SHALL stay as it was.

#### Scenario: Proxy without the socket

- **GIVEN** a socket proxy of a template that cannot open the Docker socket
- **WHEN** its healthcheck runs
- **THEN** the check fails, and the proxy becomes `unhealthy` after 3 failures

### Requirement: Healthcheck timing

Every healthcheck of the built-in templates SHALL run every 30 seconds with a 10-second timeout, SHALL mark the service `unhealthy` only after 3 failures in a row, and SHALL not count failures in the first 60 seconds after a start.

#### Scenario: Slow start

- **GIVEN** a template service whose check fails for its first 50 seconds
- **WHEN** it then passes
- **THEN** the service never becomes `unhealthy`

### Requirement: Caddy without a healthcheck

The Caddy service of the Caddy template SHALL have no healthcheck, because its image holds no program that can ask Caddy whether it serves while its admin API is off. Its socket proxy SHALL have one.

#### Scenario: Caddy template

- **WHEN** the user runs `holo docker new core caddy --template caddy`
- **THEN** `core/caddy/compose.yml` gives `caddy-socket-proxy` a healthcheck, and `caddy` none
