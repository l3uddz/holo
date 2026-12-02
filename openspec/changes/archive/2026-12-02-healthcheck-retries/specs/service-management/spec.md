## MODIFIED Requirements

### Requirement: Healthcheck timing

Every healthcheck of the built-in templates SHALL run every 30 seconds with a 10-second timeout, and SHALL not count failures in the first 60 seconds after a start. The healthcheck of `<name>-cloudflared` SHALL mark the service `unhealthy` only after 10 failures in a row. Every other healthcheck SHALL do so after 5 failures in a row.

#### Scenario: Slow start

- **GIVEN** a template service whose check fails for its first 50 seconds
- **WHEN** it then passes
- **THEN** the service never becomes `unhealthy`

#### Scenario: Short tunnel outage

- **GIVEN** `<name>-cloudflared` is running and healthy
- **WHEN** the tunnel has no connection to Cloudflare for 2 minutes, then reconnects
- **THEN** the service never becomes `unhealthy`, and autoheal does not restart it
