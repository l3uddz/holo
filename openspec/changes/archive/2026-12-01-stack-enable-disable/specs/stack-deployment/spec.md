## ADDED Requirements

### Requirement: Access on a disabled stack

`holo docker access <service>` SHALL fail before any check or change when the service's stack is disabled, with the message that `holo docker up` gives for that stack. This includes `--check`.

#### Scenario: Access refused

- **GIVEN** the disabled stack `media` with the service `plex`
- **WHEN** the user runs `holo docker access plex --check`
- **THEN** holo fails, names `holo stack enable media`, and sends no request to Cloudflare
