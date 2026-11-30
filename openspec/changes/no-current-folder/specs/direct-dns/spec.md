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
