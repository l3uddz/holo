## MODIFIED Requirements

### Requirement: Message icons

At the default level and with `-q`, each log line SHALL start with the icon of its kind, a space, and the message: `→` for a step that starts, `✓` for a step that finished, `·` for a note such as a skipped step, `!` for a warning and `✗` for an error. A detail of the line before it, such as one item of a numbered list, SHALL have no icon and SHALL be indented by four spaces.

#### Scenario: Steps, results and notes

- **WHEN** the user runs `holo docker up` on a stack with an image from `ghcr.io`, without `GHCR_TOKEN`
- **THEN** stderr shows `· GHCR_TOKEN not set; skipping GHCR login`, `→ pulling images` and `✓ stack is up`

#### Scenario: Warnings and errors

- **WHEN** a command logs a warning and then fails
- **THEN** the warning line starts with `! ` and the error line starts with `✗ `

#### Scenario: Numbered next steps

- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** stderr shows a line `· next steps for caddy:` and each numbered step below it indented by four spaces, without an icon

