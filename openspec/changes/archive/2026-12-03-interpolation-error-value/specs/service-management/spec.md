## MODIFIED Requirements

### Requirement: Override values stay out of logs

holo SHALL never log, print, or put in an error the value of a label or variable given to `override`, at any log level. Its log lines SHALL name the key and the service id, such as `set label holo.ingress of web`. holo SHALL never print the file's contents or `docker compose config` output. Compose's own error messages SHALL pass through on stderr, as `holo docker config` passes them, with the same values hidden.

#### Scenario: Verbose run

- **WHEN** the user runs `holo -vv docker override web --env API_KEY=example-value`
- **THEN** stderr names `API_KEY` and holds no `example-value`

#### Scenario: Value with a broken interpolation

- **WHEN** the user runs `holo docker override web --env 'API_KEY=example-value-${'`
- **THEN** holo fails with Compose's `invalid interpolation format for` line, restores the file, and stderr holds no `example-value`

