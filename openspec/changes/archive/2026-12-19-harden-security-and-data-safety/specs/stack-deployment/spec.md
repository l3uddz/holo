# Spec Delta

## MODIFIED Requirements

### Requirement: Missing targets of required service files

For an enabled service whose `compose.yml` or service directory itself (`<stack>/<service>`) is a link to a missing target, `holo docker up` and `holo docker config` SHALL exit with 1 and name the link before running Compose or publishing generated files. This check SHALL also run before the empty stack decision. An absent file, a disabled service, or a dangling optional `compose.local.yml` SHALL NOT trigger this refusal. It SHALL NOT block `down`.

#### Scenario: A linked service would vanish from the project

- **GIVEN** a stack with a working service and a broken `beta/compose.yml` link
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo reports the link, preserves the existing generated files and runs no Compose command

#### Scenario: A service directory itself is a broken link

- **GIVEN** a stack with a working service `alpha` and a broken symbolic link `beta` at the stack root
- **WHEN** the user runs `holo docker up` or `holo docker config`
- **THEN** holo reports the broken link `beta`, preserves existing generated files, runs no Compose command, and exits with 1

#### Scenario: Only a broken service remains

- **GIVEN** a marked stack with only a broken `beta/compose.yml` link
- **WHEN** the user runs `holo docker up`
- **THEN** holo reports the broken link and exits with 1

#### Scenario: The user disables the service

- **GIVEN** the same broken link and a `beta/.disabled` file
- **WHEN** the user runs `holo docker up`
- **THEN** holo skips the disabled service as usual

### Requirement: Secrets stay out of the output

holo SHALL never print, log or put in errors the output of `docker compose config --format json` or of the service listing, and SHALL discard their stderr, because they can hold resolved secrets. It SHALL skip a `.env` line that it cannot parse, warn only with the number of skipped lines, and never show the line. For a forwarded Docker line that contains `failed to read `, holo SHALL keep the file and any `line N`, hide the rest, and drop the later lines of that command.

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

#### Scenario: Prefixed Compose error over several lines

- **GIVEN** Compose prints `Error: failed to read /srv/app/.env: line 2: unterminated quoted value "secret` followed by `secret-line-2`
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows `Error: failed to read /srv/app/.env: line 2` with the redaction notice and shows neither `secret` nor `secret-line-2`

#### Scenario: Env-file error without a colon separator

- **GIVEN** Compose prints `failed to read /srv/app/.env secret-value` without `: `
- **WHEN** the user runs `holo docker config`
- **THEN** holo hides the text after `failed to read ` with the redaction notice and drops any later lines

#### Scenario: Value with a broken interpolation

- **GIVEN** a label of a service holds `s3cret-${`
- **WHEN** the user runs `holo docker config`
- **THEN** holo shows Compose's `invalid interpolation format for` line with the label's field, hides the rest and drops the later lines, so no line of the value shows, and exits 1
