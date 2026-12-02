## ADDED Requirements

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

An error from the API SHALL name the request, the HTTP status, and the numeric codes from Cloudflare's `errors` list. For a 401 or a 403, it SHALL add that the token may be invalid or lack a permission, and name the permissions. A 429 SHALL fail with an error that the rate limit is reached. Each request SHALL end within 30 seconds, and by the deadline of the DNS step it belongs to.

#### Scenario: Rejected token

- **GIVEN** the API answers every DNS request with 403
- **WHEN** the user runs `holo docker up` for a stack with a direct route
- **THEN** holo warns with a line that names 403 and `Zone: DNS: Edit`, and deploys the stack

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

## REMOVED Requirements

### Requirement: When holo manages DNS records

**Reason**: One scenario named `holo docker access`, which is removed.

**Migration**: See "Commands that manage DNS records".
