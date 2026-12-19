## ADDED Requirements

### Requirement: Built-in template answers during updates

When `holo update` rewrites a built-in managed template that defines questions (`caddy`), it SHALL migrate versions older than the first version with answers using the template's defaults (`http3 = false`), preserve stored `# holo-answers:` across updates from answer-bearing versions, and fail with a `holo docker configure --force` hint without changing the file when an answer-bearing version has damaged answers.

#### Scenario: Migrate Caddy v7 file without answers to v8

- **GIVEN** a stack registered as `infra` whose `caddy/compose.yml` is an unedited managed Caddy file at version 7 (with no `# holo-answers:` line)
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites `caddy/compose.yml` at version 8 with `# holo-answers: {"http3":false}`, omits `443/udp`, sets `holo.caddy.servers.protocols: "h1 h2"`, says to run `holo docker up infra`, and exits with 0

#### Scenario: Preserve stored built-in template answers across future updates

- **GIVEN** a managed Caddy file whose version is older than the binary's version, already at or above the first version with answers, and whose line 3 holds `# holo-answers: {"http3":true}`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites the file at the current version while keeping `http3 = true`, `443/udp`, and `# holo-answers: {"http3":true}`

#### Scenario: Damaged answers in a built-in template file

- **GIVEN** a managed Caddy file whose version is older than the binary's version, already at or above the first version with answers, and whose third line is not a valid `# holo-answers:` JSON object (with its header checksum matching the file body)
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged, logs an error pointing to `holo docker configure --force <stack>/<name>`, and exits with 1
