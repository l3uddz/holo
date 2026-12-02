## MODIFIED Requirements

### Requirement: Record marker

Each record that holo creates SHALL have the comment `holo: stack=<stack> service=<service>`, where `<stack>` is the stack directory name and `<service>` the Compose service name. When `namespace` is set, the comment SHALL be `holo: ns=<namespace> stack=<stack> service=<service>` instead. holo SHALL treat a record as its own only when its comment equals that text exactly. When the comment would be longer than 100 characters, holo SHALL warn, name the service, and create no record.

#### Scenario: Marker of a new record

- **GIVEN** the stack `media` with the direct service `plex`, and `public_domain` set to `example.com`
- **WHEN** holo creates the record for `plex.example.com`
- **THEN** the record's comment is `holo: stack=media service=plex`

#### Scenario: Comment in another case

- **GIVEN** a record with the comment `HOLO: stack=media service=plex`, pointing at `public_ip`, and `plex` is no longer direct
- **WHEN** the user runs `holo docker up media`
- **THEN** holo keeps the record

#### Scenario: Marker too long

- **GIVEN** a stack directory name of 90 characters with a direct service
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it cannot mark the record of that service, creates no record, and deploys the stack

#### Scenario: Marker with a namespace

- **GIVEN** `namespace` is `bob`, and the stack `media` has the direct service `plex`
- **WHEN** holo creates the record for `plex.example.com`
- **THEN** the record's comment is `holo: ns=bob stack=media service=plex`

#### Scenario: Record of a setup without a namespace

- **GIVEN** `namespace` is `bob`, and a record `plex.example.com` has the comment `holo: stack=media service=plex`
- **WHEN** the user runs `holo docker up media` or `holo docker down media`
- **THEN** holo neither changes nor deletes that record
