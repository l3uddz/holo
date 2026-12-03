## MODIFIED Requirements

### Requirement: Secrets stay out of the output

holo SHALL never print, log or put in errors the output of `docker compose config --format json` or of the service listing, and SHALL discard their stderr, because they can hold resolved secrets. It SHALL skip a `.env` line that it cannot parse, warn only with the number of skipped lines, and never show the line. For a forwarded Docker line that starts with `failed to read `, holo SHALL keep the file and any `line N`, hide the rest, and drop the later lines of that command.

#### Scenario: Secret in the resolved configuration

- **GIVEN** the resolved configuration holds a secret value
- **WHEN** the user runs `holo -vv docker up`
- **THEN** the secret appears nowhere on stdout or stderr

#### Scenario: Unparsable .env line

- **GIVEN** the stack's `.env` holds a line that cannot be parsed
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it ignored 1 line, without showing it

#### Scenario: Compose rejects an env file

- **GIVEN** line 2 of the stack's `.env` opens a quoted value and never closes it
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows Compose's `failed to read <path>/.env: line 2` without the value, and exits 1

#### Scenario: Compose error over several lines

- **GIVEN** a service env file's `${KEY:?…}` message expands a value of two lines
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows the file of Compose's `failed to read` line, and neither line of the value

#### Scenario: Value with a broken interpolation

- **GIVEN** a label of a service holds `s3cret-${`
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows Compose's `invalid interpolation format for` line with the label's field, hides the rest and drops the later lines, so no line of the value shows, and exits 1
