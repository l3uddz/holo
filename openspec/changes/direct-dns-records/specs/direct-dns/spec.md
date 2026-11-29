## ADDED Requirements

### Requirement: When holo manages DNS records

holo SHALL manage the DNS records of direct routes on `holo docker up` and `holo docker down` only, and only when `public_domain` and `public_ip` are set and a token is available: `CLOUDFLARE_API_TOKEN` in holo's environment when non-empty, else stored with `holo env`. Otherwise it SHALL send no Cloudflare request, and log one `info` line naming what is missing when the stack has direct services. `holo docker config` SHALL send no Cloudflare request.

#### Scenario: No public_ip

- **GIVEN** a stack with a direct route, a stored token, and no `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo sends no Cloudflare request, logs an `info` line that it does not manage DNS records and names `public_ip`, and deploys the stack

#### Scenario: No token

- **GIVEN** a stack with a direct route, `public_ip` set, and no token
- **WHEN** the user runs `holo docker up`
- **THEN** holo sends no Cloudflare request, logs an `info` line that names `CLOUDFLARE_API_TOKEN`, and deploys the stack without a warning

#### Scenario: Config is a check

- **GIVEN** a stack with a direct route, a stored token, and `public_ip` set
- **WHEN** the user runs `holo docker config`
- **THEN** holo sends no Cloudflare request

### Requirement: Record marker

Each record that holo creates SHALL have the comment `holo: stack=<stack> service=<service>`, where `<stack>` is the stack directory name and `<service>` the Compose service name. holo SHALL treat a record as its own only when its comment equals that text exactly. When the comment would be longer than 100 characters, holo SHALL warn, name the service, and create no record.

#### Scenario: Marker of a new record

- **GIVEN** the stack `media` with the direct service `plex`, and `public_domain` set to `example.com`
- **WHEN** holo creates the record for `plex.example.com`
- **THEN** the record's comment is `holo: stack=media service=plex`

#### Scenario: Comment in another case

- **GIVEN** a record with the comment `HOLO: stack=media service=plex`
- **WHEN** holo checks the records of the stack `media`
- **THEN** holo treats the record as not its own

### Requirement: Create missing records

For each direct route that holo wires, `holo docker up` SHALL create a DNS-only record from `<service>.<public_domain>` to `public_ip` when no `A`, `AAAA`, or `CNAME` record exists at that name: an `A` record for an IPv4 `public_ip`, an `AAAA` record for an IPv6 one, with an automatic TTL. holo SHALL log `info`: `created DNS record <hostname> for <service>`. It SHALL create nothing when an `A` or `AAAA` record at the name points at `public_ip`.

#### Scenario: New direct route

- **GIVEN** `public_ip` is `203.0.113.7`, and no record exists for `plex.example.com`
- **WHEN** the user runs `holo docker up` for a stack with the direct service `plex`
- **THEN** holo creates an `A` record `plex.example.com` with the content `203.0.113.7`, not proxied, and logs `created DNS record plex.example.com for plex`

#### Scenario: A record made by hand

- **GIVEN** an unmarked `A` record `plex.example.com` with the content `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates no record and changes nothing

#### Scenario: IPv6 address

- **GIVEN** `public_ip` is `2001:db8::7`
- **WHEN** holo creates the record of a direct route
- **THEN** the record is of type `AAAA`

### Requirement: Names that point elsewhere

When an `A`, `AAAA`, or `CNAME` record at a direct route's name points somewhere other than `public_ip`, holo SHALL warn that the name points elsewhere and the route may not reach this host, name the service and the hostname, and leave the record unchanged. It SHALL warn in the same way about each such record when another record at the name points at `public_ip`. Records of other types SHALL not matter.

#### Scenario: Tunnel record left behind

- **GIVEN** a `CNAME` record `plex.example.com` that points at a tunnel, and `plex` is now a direct service
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that `plex.example.com` points elsewhere, creates no record, and deploys the stack

#### Scenario: Old address

- **GIVEN** a record `plex.example.com` with this stack's marker and an address other than `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that the name points elsewhere, and neither changes nor deletes the record

### Requirement: Direct services

A service SHALL count as direct when its label `holo.ingress` is `direct` in the resolved configuration, also when holo wires no route for it. A service that is not in the resolved configuration, because it is disabled, removed, or behind a Compose profile that is not active, SHALL not count as direct. When holo cannot read the resolved configuration, it SHALL create and delete no record.

#### Scenario: Route skipped for a bad port

- **GIVEN** a record `plex.example.com` with the marker of this stack and service `plex`, and `plex` has `holo.ingress: direct` and `holo.port: http`
- **WHEN** the user runs `holo docker up`
- **THEN** holo wires no route for `plex`, and keeps the record

### Requirement: Delete records that are no longer needed

`holo docker up` and `holo docker down` SHALL delete a record only when its comment is this stack's marker for a service that is not direct, it is an `A` or `AAAA` record, its name is `<service>.<public_domain>`, and it points at `public_ip`. holo SHALL log `info`: `deleted DNS record <hostname> of <service>, which is no longer a direct route`. It SHALL never delete or change any other record.

#### Scenario: Service switched to a tunnel route

- **GIVEN** a record `plex.example.com` with the marker of this stack and service `plex`, pointing at `public_ip`, and `plex` now has `holo.ingress: public`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes the record and logs that `plex` is no longer a direct route

#### Scenario: Record of another host

- **GIVEN** a record with this stack's marker for a service that is not direct, which points at another address
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the record

#### Scenario: Record of another stack

- **GIVEN** a record with the marker of the stack `other`
- **WHEN** the user runs `holo docker up` for the stack `media`
- **THEN** holo keeps the record

### Requirement: DNS records on down

When it manages DNS records, `holo docker down` SHALL read the resolved configuration after it generates the files, delete the records that are no longer needed, and then stop the stack. It SHALL keep the records of direct services and create none. When the configuration cannot be read, holo SHALL warn, delete nothing, and still stop the stack.

#### Scenario: Disabled service

- **GIVEN** a record for `plex` with this stack's marker, pointing at `public_ip`, and `plex` was disabled with `holo docker disable plex`
- **WHEN** the user runs `holo docker down`
- **THEN** holo deletes the record of `plex`, keeps the records of the stack's direct services, and stops the stack

### Requirement: DNS problems never fail a command

A failed Cloudflare request SHALL give a warning that names the step, and holo SHALL go on with the next record and with the command. When the stack has no direct services, a failure to find the zone or to list the marked records SHALL be logged at `debug` instead. The DNS step of one stack SHALL end within 30 seconds. Its log lines SHALL never hold the token, `public_ip`, or a message text from Cloudflare.

#### Scenario: Token without DNS permission

- **GIVEN** a stack with a direct route, and a token that lacks `Zone: DNS: Edit`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it could not manage the DNS records, names the permissions, and deploys the stack with exit code 0

### Requirement: DNS records of several stacks

Each stack SHALL manage only the records with its own marker. `holo docker up --all` and `holo docker down --all` SHALL handle each stack's records on their own, in the order of the stacks.

#### Scenario: Two stacks in one zone

- **GIVEN** the registered stacks `media` and `tools`, where `tools` has no direct services, and a record with the marker of `media` and its direct service `plex`
- **WHEN** the user runs `holo docker up --all`
- **THEN** holo keeps the record of `plex`
