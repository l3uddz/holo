# Spec Delta

## ADDED Requirements

### Requirement: Active Cloudflare zone

When looking up `public_domain` in Cloudflare, holo SHALL require the API `result` to be a JSON array and SHALL choose the single zone whose `status` is `active`. If no active zone matches, or more than one active zone matches, holo SHALL fail clearly with a warning instead of choosing an inactive or arbitrary zone.

#### Scenario: Pending duplicate zone alongside active zone

- **GIVEN** Cloudflare returns both a `pending` zone and an `active` zone for `example.com`
- **WHEN** holo resolves the zone for direct DNS
- **THEN** holo selects the `active` zone and skips the `pending` one

## MODIFIED Requirements

### Requirement: Without the read of every profile

When `docker compose … --profile * config --format json` fails on `up`, holo SHALL still delete the records of services that are in the active configuration and not labelled `holo.ingress: direct` there, as the other rules allow, because a service has the same labels with every profile. It SHALL delete no other record, and warn when it keeps one for this reason, including when all active services are filtered out by profiles. On `down`, it SHALL delete no record.

#### Scenario: Switch to the tunnel while a profile cannot be read

- **GIVEN** records with this stack's marker for `plex` and for the removed service `old`, `plex` changed to `holo.ingress: public`, and `docker compose … --profile * config --format json` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes the record of `plex` before `docker compose up -d`, keeps the record of `old`, and warns that it checked only the services of the active configuration

#### Scenario: All profiles inactive on up while full profile read fails

- **GIVEN** a stack whose services all require an inactive profile, a record with this stack's marker for `plex`, and `docker compose … --profile * config --format json` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns about checking only active services (not about `down`) and deletes no record

### Requirement: Stacks that cannot be read

When the stack, or another registered stack, has no service, no base `compose.yml`, and no `.holo-stack` marker, or cannot be read, holo SHALL delete no record for the stack. A link in the stack root whose target cannot be read SHALL count as a stack that cannot be read. The stack, or a registered stack, with the marker and no service SHALL count as a stack without services, not as one that cannot be read. Hidden or non-directory entries with non-UTF-8 names SHALL be ignored.

#### Scenario: Unreadable stack directory

- **GIVEN** the registered stack `b` has a service directory that holo may not enter, and a record with this stack's marker for a removed service
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes no record

#### Scenario: Non-UTF-8 regular file in another registered stack

- **GIVEN** the registered stack `b` has a regular file whose filename contains invalid UTF-8 bytes, and stack `a` has a stale record for a removed service
- **WHEN** the user runs `holo docker up a`
- **THEN** holo ignores the regular file in `b` and still deletes the stale record of `a`

#### Scenario: Link to a mount that is down

- **GIVEN** `plex` of this stack is a link to a directory on a mount that is not up, another service remains, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo deletes no record

#### Scenario: Empty mount point

- **GIVEN** the registered stack `b` is an empty directory because its mount is not up, and a record with this stack's marker for a removed service `plex`, while `b` normally has `plex`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes no record

#### Scenario: Own stack is an empty mount point

- **GIVEN** the stack's directory is empty because its mount is not up, and records with this stack's marker point at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo deletes no record

#### Scenario: Own stack without services

- **GIVEN** the stack keeps its `.holo-stack` marker, all its service directories were removed, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo stops the stack, then deletes the record of `plex`

#### Scenario: Another stack is new and empty

- **GIVEN** the registered stack `b` holds only `.holo-stack`, and a record with this stack's marker for a removed service `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes the record of `plex`

### Requirement: API errors

An error from the API SHALL name the request, the HTTP status, and the numeric codes from Cloudflare's `errors` list. For a 401 or a 403, it SHALL add that the token may be invalid or lack a permission, and name the permissions. A 429 SHALL fail with an error that the rate limit is reached. Each request SHALL end within 30 seconds, and by the deadline of the DNS step it belongs to. When page 1 reports more pages than holo's page limit, holo SHALL fail immediately.

#### Scenario: Rejected token

- **GIVEN** the API answers every DNS request with 403
- **WHEN** the user runs `holo docker up` for a stack with a direct route
- **THEN** holo warns with a line that names 403 and `Zone: DNS: Edit`, and deploys the stack

#### Scenario: Paginated list exceeds page limit

- **GIVEN** page 1 of a Cloudflare list response reports `total_pages` greater than holo's page limit
- **WHEN** holo fetches that list
- **THEN** holo fails immediately without requesting page 2
