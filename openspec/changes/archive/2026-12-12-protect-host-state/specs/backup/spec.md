# Spec Delta

## MODIFIED Requirements

### Requirement: Helper command in the debug log

With `-v`, holo SHALL log each helper's full `docker run` command with stored environment values masked at debug level before it starts the helper.

#### Scenario: Helper command at debug level

- **GIVEN** the app `plex` has a data folder
- **WHEN** the user runs `holo -v backup create plex`
- **THEN** a debug line shows `docker run --rm -i` with both `--mount type=bind,"source=…",…` fields and `__helper archive`

#### Scenario: A resolved exclusion contains a stored value

- **GIVEN** a Compose label resolves to an exclusion containing a value from `holo env`
- **WHEN** the user runs `holo -v backup create`
- **THEN** the debug line masks that value and the archive still excludes the matching path

### Requirement: Secrets stay out of output

holo SHALL never print the contents of an archived file, of `env.toml`, or of a container's environment. When reporting archive contents, holo SHALL name files, sizes and counts only. When showing exclusions, holo SHALL mask stored values. Invalid exclusion errors SHALL identify the source without revealing a stored value in the pattern or the underlying error.

#### Scenario: Stored token

- **GIVEN** `holo env` holds `CLOUDFLARE_API_TOKEN`
- **WHEN** the user runs `holo backup create` and `holo restore` at any verbosity
- **THEN** the token's value appears in no output

#### Scenario: Preview and validation of a resolved exclusion

- **GIVEN** a service uses a stored value in `holo.backup.exclude`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** the preview shows the exclusion with the value masked
- **AND** if the pattern is invalid, holo exits with 1 and names the source without showing the raw pattern
