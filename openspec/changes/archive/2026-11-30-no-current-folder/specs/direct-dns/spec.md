# Spec Delta

## MODIFIED Requirements

### Requirement: DNS records of several stacks

holo SHALL read all records at a route's name to decide what to create, and delete only records with its own stack's marker. A record of a service for which another registered stack has a service directory of the same name SHALL stay, with an `info` line, and holo SHALL delete nothing when it cannot read every registered stack. `holo docker up` and `down` across several stacks SHALL handle each stack's records on their own.

#### Scenario: Service moved to another stack

- **GIVEN** a record with the marker of the stack `a` for `plex`, pointing at `public_ip`, and the directory `plex` moved to the registered stack `b`
- **WHEN** the user runs `holo docker up`, in either order of the stacks
- **THEN** holo keeps the record, and creates no second record

#### Scenario: Moved service switched to the tunnel

- **GIVEN** the same record, and `plex` in `b` changed to `holo.ingress: public`
- **WHEN** the user runs `holo docker up` for `b`
- **THEN** holo keeps the record, and warns that it blocks Dockflare's `CNAME`

#### Scenario: Same stack name on two hosts

- **GIVEN** a record with the marker of the stack `media` for `plex`, pointing at another host's address, and this host's stack `media` has no service `plex`
- **WHEN** the user runs `holo docker up` on this host
- **THEN** holo keeps the record

### Requirement: Record marker

Each record that holo creates SHALL have the comment `holo: stack=<stack> service=<service>`, where `<stack>` is the stack directory name and `<service>` the Compose service name. holo SHALL treat a record as its own only when its comment equals that text exactly. When the comment would be longer than 100 characters, holo SHALL warn, name the service, and create no record.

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

### Requirement: A service directory without its compose.yml

A directory in `core` or `app` of a stack SHALL count as a service directory for the DNS records also when it holds no `compose.yml`, such as while it is being restored. holo SHALL keep the record of a service with such a directory in this stack, in either group and also when the other group has a complete directory of that name, with an `info` line, or in another registered stack.

#### Scenario: Own directory being restored

- **GIVEN** a record with this stack's marker for `plex`, and `app/plex` exists without its `compose.yml`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the record, and logs that the service directory has no `compose.yml`

#### Scenario: Directory in another stack being restored

- **GIVEN** a record with this stack's marker for `plex`, which this stack no longer has, and the registered stack `b` has `app/plex` without its `compose.yml`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo keeps the record

### Requirement: Delete records that are no longer needed

holo SHALL delete a record only when its comment is this stack's marker for a service that is not direct, has no direct route in this run, and has no service directory of that name in another registered stack, it is an `A` or `AAAA` record that is not proxied, its name is `<service>.<public_domain>`, and it points at `public_ip`. It SHALL log `info`: `deleted DNS record <hostname> of <service>, which is no longer a direct route`. It SHALL never delete or change any other record.

#### Scenario: Removed service

- **GIVEN** a record `plex.example.com` with the marker of this stack and service `plex`, pointing at `public_ip`, and the directory of `plex` was removed, while another service remains
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes the record after `docker compose up -d` succeeds, and logs that `plex` is no longer a direct route

#### Scenario: Record of another host

- **GIVEN** a record with this stack's marker for a service that is not direct, which points at another address
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the record

#### Scenario: Record of another stack

- **GIVEN** a record with the marker of the stack `other`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo keeps the record

#### Scenario: Pull fails

- **GIVEN** a record with this stack's marker for a removed service, pointing at `public_ip`
- **WHEN** `docker compose pull` fails during `holo docker up`
- **THEN** holo deletes no record

### Requirement: Stacks that cannot be read

When the stack, or another registered stack, has no service, no base `compose.yml`, and no `core/` or `app/` folder, or cannot be read, holo SHALL delete no record for the stack. A link in `core` or `app` whose target cannot be read SHALL count as a stack that cannot be read. The stack, or a registered stack, with a `core/` or `app/` folder and no service SHALL count as a stack without services, not as one that cannot be read.

#### Scenario: Unreadable stack directory

- **GIVEN** the registered stack `b` has a service directory that holo may not enter, and a record with this stack's marker for a removed service
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes no record

#### Scenario: Link to a mount that is down

- **GIVEN** `app/plex` of this stack is a link to a directory on a mount that is not up, another service remains, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up`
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

- **GIVEN** the stack keeps its `app/` folder, all its service directories were removed, and a record with this stack's marker for `plex` points at `public_ip`
- **WHEN** the user runs `holo docker down`
- **THEN** holo stops the stack, then deletes the record of `plex`

#### Scenario: Another stack is new and empty

- **GIVEN** the registered stack `b` has only empty `core/` and `app/` folders, and a record with this stack's marker for a removed service `plex` points at `public_ip`
- **WHEN** the user runs `holo docker up a`, where `a` is this stack
- **THEN** holo deletes the record of `plex`

## REMOVED Requirements

### Requirement: A stack that shares a registered name

**Reason**: It covered stacks chosen with `--dir` or found from the current folder, which no longer exist. Every stack that runs is now registered, so two registered stacks share a directory name only through a link.

**Migration**: None. The check stays as "A registered link that shares the name".

## ADDED Requirements

### Requirement: A registered link that shares the name

When another registered stack's directory name, as stored or after canonicalization, equals the directory name of the stack that runs, and the two paths do not both canonicalize to the same directory, holo SHALL warn once, log no `info` line, and send no Cloudflare request for it.

#### Scenario: Registered link whose target has the name

- **GIVEN** the registered stack `link` at `/srv/link`, a symlink to `/data/media`, and the registered stack `media` at `/other/media`
- **WHEN** the user runs `holo docker up media`
- **THEN** holo warns that another stack has the name `media`, and sends no Cloudflare request for `media`

#### Scenario: Same stack through its link

- **GIVEN** the registered stack `link` at `/srv/link`, a symlink to `/data/media`, and no other stack named `media`
- **WHEN** the user runs `holo docker up link`
- **THEN** holo sends its Cloudflare requests as usual
