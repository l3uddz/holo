# direct-dns Specification

## Purpose

Define how `holo docker up` and `holo docker down` keep the DNS-only Cloudflare records of direct routes: when holo manages them, how it marks its own records, which records it creates and deletes, how a switch between a direct route and a tunnel route works, and why a DNS problem never fails a command.

## Requirements

### Requirement: Why holo skips DNS records

When `holo docker up` does not manage DNS records and the stack has direct routes, holo SHALL log one `info` line that it does not manage their DNS records, naming what is missing: `public_ip`, `CLOUDFLARE_API_TOKEN`, or a stack directory name that holo can use. When another registered stack has the directory name, holo SHALL warn instead, as below. In every other case it SHALL log this at `debug`.

#### Scenario: No public_ip

- **GIVEN** a stack with a direct route, a stored token, and no `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo sends no Cloudflare request, logs an `info` line that names `public_ip`, and deploys the stack

#### Scenario: No token

- **GIVEN** a stack with a direct route, `public_ip` set, and no token
- **WHEN** the user runs `holo docker up`
- **THEN** holo sends no Cloudflare request, logs an `info` line that names `CLOUDFLARE_API_TOKEN`, and deploys the stack without a warning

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

### Requirement: Create missing records

For each direct route that holo wires, `holo docker up` SHALL create a DNS-only record from `<service>.<public_domain>` to `public_ip`, with an automatic TTL, when no `CNAME` and no record of the same type exist at that name: an `A` record for an IPv4 `public_ip`, an `AAAA` record for an IPv6 one. It SHALL log `info`: `created DNS record <hostname> for <service>`. It SHALL create nothing when a record of that type at the name points at `public_ip`.

#### Scenario: New direct route

- **GIVEN** `public_ip` is `203.0.113.7`, and no record exists for `plex.example.com`
- **WHEN** the user runs `holo docker up` for a stack with the direct service `plex`
- **THEN** holo creates an `A` record `plex.example.com` with the content `203.0.113.7`, not proxied, and logs `created DNS record plex.example.com for plex`

#### Scenario: A record made by hand

- **GIVEN** an unmarked `A` record `plex.example.com` that is not proxied, with the content `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo creates no record and changes nothing

#### Scenario: IPv6 address

- **GIVEN** `public_ip` is `2001:db8::7`, and an `A` record `plex.example.com` points at `192.0.2.10`
- **WHEN** holo checks the record of the direct route `plex`
- **THEN** holo creates an `AAAA` record, and does not warn about the `A` record

#### Scenario: Proxied record

- **GIVEN** an `A` record `plex.example.com` with the content `public_ip` that is proxied
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that the direct route needs a DNS-only record, and changes nothing

### Requirement: Names that point elsewhere

When a `CNAME`, or a record of the type holo would create, at a direct route's name points somewhere other than `public_ip`, holo SHALL warn that the name points elsewhere and the route may not reach this host, name the service and the hostname, and leave the record unchanged. Records of the other address family, or of another type such as `TXT`, SHALL not matter.

#### Scenario: Old address

- **GIVEN** a record `plex.example.com` with this stack's marker and an address other than `public_ip`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that the name points elsewhere, and neither changes nor deletes the record

### Requirement: Dockflare's record at a direct name

When the record that points elsewhere is a `CNAME` to a `.cfargotunnel.com` name, holo SHALL add to the warning that Dockflare's record goes once its rule is deleted in Dockflare or its grace period ends, and that a later `holo docker up` then creates the record. holo SHALL never change or delete that `CNAME`.

#### Scenario: Switched from a tunnel route

- **GIVEN** `plex` changed from `holo.ingress: public` to `holo.ingress: direct`, and `plex.example.com` is still Dockflare's `CNAME` to a `.cfargotunnel.com` name
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that `plex.example.com` points elsewhere and names Dockflare's grace period, changes no record, and deploys the stack

#### Scenario: After Dockflare removed its record

- **GIVEN** the same service, and Dockflare has since deleted its `CNAME`
- **WHEN** the user runs `holo docker up` again
- **THEN** holo creates the `A` record of `plex.example.com`

### Requirement: Direct services

A service SHALL count as direct when its label `holo.ingress` is `direct` in `docker compose … --profile * config --format json` or in the active configuration, also when holo wires no route for it. A disabled or removed service SHALL not count as direct. When that command fails, or its output has no `services` object, holo SHALL delete only as "Without the read of every profile" says. When the active configuration cannot be read, holo SHALL create and delete no record.

#### Scenario: Route skipped for a bad port

- **GIVEN** a record `plex.example.com` with the marker of this stack and service `plex`, and `plex` has `holo.ingress: direct` and `holo.port: http`
- **WHEN** the user runs `holo docker up`
- **THEN** holo wires no route for `plex`, and keeps the record

#### Scenario: Inactive profile

- **GIVEN** a record with this stack's marker for `plex`, and `plex` has `holo.ingress: direct` and a Compose profile that is not active
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the record

#### Scenario: Configuration cannot be read

- **GIVEN** a record with this stack's marker for a service that was removed, and `docker compose config --format json` fails
- **WHEN** the user runs `holo docker up`
- **THEN** holo sends no Cloudflare request, and keeps the record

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

### Requirement: A service directory without its compose.yml

A visible directory in the root of a stack SHALL count as a service directory for the DNS records also when it holds no `compose.yml`, such as while it is being restored. holo SHALL keep the record of a service with such a directory in this stack, with an `info` line, or in another registered stack.

#### Scenario: Own directory being restored

- **GIVEN** a record with this stack's marker for `plex`, and `plex` exists without its `compose.yml`
- **WHEN** the user runs `holo docker up`
- **THEN** holo keeps the record, and logs that the service directory has no `compose.yml`

#### Scenario: Directory in another stack being restored

- **GIVEN** a record with this stack's marker for `plex`, which this stack no longer has, and the registered stack `b` has `plex` without its `compose.yml`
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

### Requirement: Check again before a delete

Right before it deletes a record, holo SHALL read that record again by its ID. It SHALL keep the record unless it still has exactly the comment and the name it had in the list, is an `A` or `AAAA` record that is not proxied, and points at `public_ip`.

#### Scenario: Record changed after the list

- **GIVEN** a record that holo would delete, which the user makes proxied after holo listed it
- **WHEN** holo reads the record again before the delete
- **THEN** holo keeps the record

#### Scenario: Record given to another service

- **GIVEN** a record that holo would delete for the removed service `old`, whose comment and name the user changes to those of the direct service `plex` after holo listed it
- **WHEN** holo reads the record again before the delete
- **THEN** holo keeps the record

### Requirement: Switch from a direct route to a tunnel route

When the service of a record that holo would delete is in the active configuration, `holo docker up` SHALL delete that record after `docker compose pull` and before `docker compose up -d`, so that Dockflare can create its `CNAME` when the container starts.

#### Scenario: Service moved from Caddy to Dockflare

- **GIVEN** a record `plex.example.com` with the marker of this stack and service `plex`, pointing at `public_ip`, and `plex` changed from `holo.ingress: direct` to `holo.ingress: public`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes the record before it runs `docker compose up -d`, and creates no record for `plex`

#### Scenario: Own Dockflare labels

- **GIVEN** a record for `plex` with this stack's marker, pointing at `public_ip`, and `plex` now has its own `dockflare.hostname` label and no `holo.ingress`
- **WHEN** the user runs `holo docker up`
- **THEN** holo deletes the record before it runs `docker compose up -d`

#### Scenario: Start fails after the delete

- **GIVEN** holo deleted the record of `plex` before `docker compose up -d`
- **WHEN** `docker compose up -d` fails
- **THEN** holo deletes no further record, exits with a failure code, and a later successful `holo docker up` starts `plex`, which lets Dockflare create its record

### Requirement: Restart hint after a switch to the tunnel

When holo deletes a record before `docker compose up -d` and the service has a tunnel route or its own `dockflare.*` labels, the `deleted DNS record` line SHALL add: `if <service> is not recreated, restart it or start a reconciliation in Dockflare`.

#### Scenario: Hint for a tunnel route

- **GIVEN** `plex` changed from `holo.ingress: direct` to `holo.ingress: public`, with its record marked by this stack
- **WHEN** the user runs `holo docker up`
- **THEN** the `deleted DNS record` line for `plex` holds the restart hint

#### Scenario: No hint without a tunnel

- **GIVEN** `plex` changed from `holo.ingress: direct` to `holo.ingress: none`
- **WHEN** the user runs `holo docker up`
- **THEN** the `deleted DNS record` line for `plex` holds no restart hint

### Requirement: Failed delete before the start

When the read again or the delete before `docker compose up -d` fails or runs out of time, holo SHALL warn that it could not delete the record. A service with neither a tunnel route nor its own `dockflare.*` labels SHALL get no Dockflare text.

#### Scenario: Delete refused for a service without a tunnel

- **GIVEN** `plex` changed from `holo.ingress: direct` to `holo.ingress: none`, and the token may not delete records
- **WHEN** holo deletes the record before `docker compose up -d`
- **THEN** holo warns that it could not delete the record, without naming Dockflare

### Requirement: Where the Dockflare fix appears

When a record is a confirmed blocker of a tunnel route that holo wires, from the list or the read again, the blocked-tunnel warning SHALL give the Dockflare fix. Otherwise, when a delete or read again failed and the service has a tunnel route or its own `dockflare.*` labels, the delete warning SHALL give it. The fix SHALL appear once per record.

#### Scenario: Read again fails for own Dockflare labels

- **GIVEN** `plex` has its own `dockflare.hostname` label, and the read again of its marked record times out
- **WHEN** holo finishes the deletes before `docker compose up -d`
- **THEN** the delete warning gives the Dockflare fix

### Requirement: Latest look at a blocking record

holo SHALL judge whether a record still blocks a tunnel route by its latest look at it, from the list of the tunnel name and from a read again before a delete, joined by record ID. A record seen only through the read again SHALL count, and the Dockflare fix SHALL appear once per record. A record that a read again showed gone, at another name, or of a type other than `A` or `AAAA` SHALL get no blocked-tunnel warning.

#### Scenario: Record renamed between the phases

- **GIVEN** a record of `plex` that holo would delete, which the user renames to `old-plex.example.com` after holo listed it, and `plex` now has `holo.ingress: public`
- **WHEN** holo reads the record again before the delete
- **THEN** holo keeps the record, and gives no blocked-tunnel warning for `plex.example.com`

#### Scenario: Record removed between the phases

- **GIVEN** a record of `plex` that holo would delete, which the user deletes after holo listed it, and `plex` now has `holo.ingress: public`
- **WHEN** holo reads the record again and gets a 404
- **THEN** holo gives no warning about the record

#### Scenario: Blocker seen only on the read again

- **GIVEN** the list of the tunnel name `plex.example.com` fails, holo's marked record there reads back unchanged, and its delete is refused
- **WHEN** holo finishes the deletes before `docker compose up -d`
- **THEN** holo warns once that the record blocks Dockflare's `CNAME`, with the Dockflare fix

### Requirement: Tunnel routes blocked by an address record

For each tunnel route that holo wires, `holo docker up` SHALL list the records at its hostname before the GHCR login. After the deletes before `docker compose up -d`, holo SHALL warn about each `A` or `AAAA` record there that may still hold the name, judged by holo's latest look at it. The warning SHALL say that the record blocks Dockflare's `CNAME`, name the service and the hostname, and say to delete the record, then restart the service or start a reconciliation in Dockflare.

#### Scenario: Record made by hand

- **GIVEN** an unmarked `A` record `plex.example.com`, and `plex` changed from `holo.ingress: direct` to `holo.ingress: public`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that the record blocks Dockflare's `CNAME`, keeps it, and deploys the stack

#### Scenario: Record changed between the phases

- **GIVEN** a record of `plex` with this stack's marker that holo would delete, which the user makes proxied after holo listed it, and `plex` now has `holo.ingress: public`
- **WHEN** holo reads the record again before the delete
- **THEN** holo keeps the record and warns that it blocks Dockflare's `CNAME`

### Requirement: DNS records on down

When it manages DNS records, `holo docker down` SHALL read which services are direct after it generates the files, stop the stack, and then delete the records that are no longer needed. It SHALL keep the records of direct services and create none. When the read fails, or the stack does not stop, holo SHALL delete nothing; a failed read SHALL still stop the stack, and warn when the stack has marked records.

#### Scenario: Disabled service

- **GIVEN** a record for `plex` with this stack's marker, pointing at `public_ip`, and `plex` was disabled with `holo docker disable plex`
- **WHEN** the user runs `holo docker down`
- **THEN** holo stops the stack, then deletes the record of `plex`, and keeps the records of the stack's direct services

#### Scenario: Read fails on down

- **GIVEN** a record for a disabled service with this stack's marker, and `docker compose … --profile * config --format json` fails
- **WHEN** the user runs `holo docker down`
- **THEN** holo warns, stops the stack, and deletes no record

### Requirement: DNS problems never fail a command

A failed Cloudflare request SHALL give a warning that names the step, and holo SHALL go on with the next record and with the command. When the stack has no direct services, a 401 or 403 in the zone lookup or a list request SHALL be logged at `debug` instead. Each DNS step of `up` and `down` SHALL end within 10 seconds of its start; time in `docker` SHALL not count. Its log lines SHALL never hold the token, `public_ip`, or a message text from Cloudflare.

#### Scenario: Token without DNS permission

- **GIVEN** a stack with a direct route, and a token that lacks `Zone: DNS: Edit`
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it could not manage the DNS records, names the permissions, and deploys the stack with exit code 0

#### Scenario: No zone for the domain

- **GIVEN** no zone that the token can read serves `public_domain`
- **WHEN** the user runs `holo docker up` for a stack with a direct route
- **THEN** holo warns that it found no zone, and deploys the stack

#### Scenario: Create that another run won

- **GIVEN** the create of `plex.example.com` fails because the record now exists
- **WHEN** holo handles the error
- **THEN** holo warns and deploys the stack

#### Scenario: Tunnel routes only, with an Access token

- **GIVEN** a stack with tunnel routes and no direct services, and a token without `Zone: DNS: Edit`
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs the 403 at `debug` only, and deploys the stack

#### Scenario: Delete refused after the last switch

- **GIVEN** the last direct service of a stack changed to `holo.ingress: public`, and the token may list records but not delete them
- **WHEN** the user runs `holo docker up`
- **THEN** holo warns that it could not delete the record, and that the record blocks Dockflare's `CNAME`

#### Scenario: Slow pull

- **GIVEN** a stack whose record holo deletes before `docker compose up -d`, and `docker compose pull` takes longer than 10 seconds
- **WHEN** the user runs `holo docker up`
- **THEN** holo still deletes the record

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

### Requirement: Cloudflare API token

holo SHALL take the token from `CLOUDFLARE_API_TOKEN` in its environment when non-empty, else from `CLOUDFLARE_API_TOKEN` stored with `holo env`. The token needs the permissions `Zone: Zone: Read` and `Zone: DNS: Edit`.

#### Scenario: Token in both places

- **GIVEN** `CLOUDFLARE_API_TOKEN` is set in holo's environment and another value is stored with `holo env`
- **WHEN** the user runs `holo docker up` for a stack with a direct route
- **THEN** holo sends the value from its environment

### Requirement: The Cloudflare token stays private

holo's own API requests SHALL send the token as a bearer token only to the API origin, which is `https://api.cloudflare.com`: the same scheme, host and port. They SHALL follow no redirect: a redirect SHALL be an error. holo SHALL never put the token, a request header, a `Location` value or a message text from Cloudflare in its own log lines, errors, or stdout, at any verbosity.

#### Scenario: API redirect

- **GIVEN** the API answers a request with a 302
- **WHEN** holo sends that request
- **THEN** holo fails without following the redirect, and sends the token nowhere else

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

### Requirement: Test address for Cloudflare

A release build SHALL always use `https://api.cloudflare.com` and ignore `HOLO_CLOUDFLARE_API`. A debug build SHALL use `HOLO_CLOUDFLARE_API` as the API origin when it is an `http://` URL on `127.0.0.1` or `localhost` with no path. It SHALL then ignore proxy variables. Any other value SHALL be an error.

#### Scenario: Release build

- **GIVEN** a release build of holo
- **WHEN** the user runs `holo docker up` with `HOLO_CLOUDFLARE_API=http://127.0.0.1:9`
- **THEN** holo sends its API requests to `https://api.cloudflare.com`

### Requirement: Commands that manage DNS records

Only the `holo docker up` and `holo docker down` commands SHALL manage the DNS records of direct routes. They SHALL do so only when `public_domain` and `public_ip` are set, a token is available (`CLOUDFLARE_API_TOKEN` in holo's environment when non-empty, else stored with `holo env`), the stack directory name uses only ASCII letters, digits, `.`, `_`, and `-`, and no other registered stack has that directory name. Otherwise holo SHALL send no Cloudflare request.

#### Scenario: Config is a check

- **GIVEN** a stack with a direct route, a stored token, and `public_ip` set
- **WHEN** the user runs `holo docker config`
- **THEN** holo sends no Cloudflare request

#### Scenario: Disable sends no request

- **WHEN** the user runs `holo docker disable plex`
- **THEN** holo sends no Cloudflare request, and the record of `plex` stays until the next `holo docker up` or `holo docker down`

### Requirement: Active Cloudflare zone

When looking up `public_domain` in Cloudflare, holo SHALL require the API `result` to be a JSON array and SHALL choose the single zone whose `status` is `active`. If no active zone matches, or more than one active zone matches, holo SHALL fail clearly with a warning instead of choosing an inactive or arbitrary zone.

#### Scenario: Pending duplicate zone alongside active zone

- **GIVEN** Cloudflare returns both a `pending` zone and an `active` zone for `example.com`
- **WHEN** holo resolves the zone for direct DNS
- **THEN** holo selects the `active` zone and skips the `pending` one
