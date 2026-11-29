# Design: DNS records for direct routes

## Context

`holo docker up` already plans direct routes (`ingress.rs`) from `docker compose config --format json` and writes their Caddy labels. `holo-cloudflare` already has an API client for `holo docker access`: it sends the token only to `https://api.cloudflare.com`, follows no redirect, reads every page of a list, and has a per-check deadline. It has GET and POST only.

Several hosts, and several stacks on one host, can share one Cloudflare zone. One `holo docker up` sees one stack, and `holo docker up --all` sees one stack at a time. So the rules below only ever look at what one stack owns, and need no state beyond the zone itself.

## Goals

- Create the missing record of each direct route that holo wires.
- Delete a record only when holo can prove it made it for this stack, for a service that is no longer direct, pointing at this host.
- Never fail `up` or `down` because of DNS.

## Decisions

### When holo manages records

Holo manages records on `up` and `down` only, when all three hold:

1. `public_domain` is set;
2. `public_ip` is set;
3. a token is available: `CLOUDFLARE_API_TOKEN` in holo's environment when non-empty, else stored with `holo env`.

Otherwise it sends no request. If the stack has direct services, it logs one `info` line that it does not manage their DNS records and names what is missing (`public_ip`, or the token). For a stack without direct services it logs at `debug`. The check for a token does not go through the client's "no token" error, so a missing token is quiet.

`holo docker config` never sends a request: it is a check that changes nothing.

### The marker

Each record holo creates has the comment `holo: stack=<stack> service=<service>`. `<stack>` is the stack directory name, which is also the Compose project name. `<service>` is the Compose service name, a lowercase DNS label, which is also the first label of the hostname.

Cloudflare limits comments to 100 characters on the Free plan. When the marker is longer, holo warns that it cannot mark the record, names the service, and creates nothing. The user then creates the record by hand.

Cloudflare's comment filters ignore case, and holo does not trust a filter to be exact. Holo checks every listed record again: the comment must equal the marker exactly, byte for byte.

### Which services are direct

Two sets come from the resolved configuration:

- **Routes**: the direct routes that holo wires, each with its hostname `<service>.<public_domain>`. Holo creates records for these.
- **Kept**: every service whose label `holo.ingress` is `direct`, whatever holo did with its route. A service with a bad `holo.port`, with its own `holo.caddy` labels, or whose name another registered stack uses, gets no route, but it is still direct. Its record stays.

A service that is not in the resolved configuration is not direct. That covers a service that is disabled (`.disabled`), removed, or behind a Compose profile that is not active. Its record is deleted. The next `up` with the service back creates the record again.

When holo cannot read the resolved configuration, it does not know which services are direct. Then it skips DNS completely: it creates and deletes nothing. On `up` this already happens, because the host checks are skipped. On `down` holo warns and goes on stopping the stack.

### Creating

For each route, holo lists the records named exactly `<hostname>` (`name.exact`), of every type. Holo only looks at `A`, `AAAA` and `CNAME` records, because only those decide where the name points; a `TXT` or `MX` record at the name does not matter.

- A record of type `A` or `AAAA` whose content is `public_ip` exists, with or without a marker: the name points here. Holo creates nothing and logs at `debug`. It warns about each other `A`, `AAAA`, or `CNAME` record at the name, because the name then also points elsewhere.
- No record points here, but an `A`, `AAAA`, or `CNAME` record exists: holo warns that the name points elsewhere and that the route may not reach this host, and creates nothing. A tunnel route's `CNAME` from Dockflare, after a service changed from `public` to `direct`, is such a case; it goes away when Dockflare removes it, and the next `up` creates the record.
- No such record exists: holo creates `{type, name, content: public_ip, ttl: 1, proxied: false, comment: marker}`. `type` is `A` for an IPv4 `public_ip` and `AAAA` for an IPv6 one. `ttl: 1` is Cloudflare's "automatic". It logs `info`: `created DNS record <hostname> for <service>`.

Content is compared as IP addresses, so two spellings of one IPv6 address match.

### Deleting

Holo lists the records whose comment starts with `holo: stack=<stack> service=` (`comment.startswith`). It deletes a record only when every one of these holds:

1. its comment, without the prefix, is a service name, and the whole comment equals that service's marker;
2. that service is not in the kept set;
3. its type is `A` or `AAAA`;
4. its name equals `<service>.<public_domain>`, ignoring ASCII case;
5. its content is `public_ip`.

It logs `info`: `deleted DNS record <hostname> of <service>, which is no longer a direct route`. A marked record that fails 3, 4, or 5 stays, logged at `debug` only: another host may run a stack with the same name, and its records point at its own address.

### `--all`

`holo docker up --all` and `down --all` run the stacks one after the other, each with its own marker. A stack deletes only records whose comment names it, so one stack never deletes another stack's records. Two hosts with stacks of the same name never delete each other's records, because each deletes only records that point at its own `public_ip`. Two hosts that run the same direct service name in one zone both want one hostname. The second one warns that the name points elsewhere.

### Order

- `up`: after the host checks and the networks, before the GHCR login. The record then exists while images pull, so Caddy can get its certificate as soon as it starts.
- `down`: after generating the files and before `docker compose down`. Holo reads the resolved configuration first, only when it manages records.

### Errors and logs

Each Cloudflare error becomes one warning that names the step, and holo goes on with the next record, or with the command. One exception: when the stack has no direct services and holo cannot find the zone or list the marked records, it logs at `debug`. A stack that never used direct routes then stays quiet with a token that lacks `Zone: DNS: Edit`.

The DNS step has one deadline of 30 seconds per stack, with `set_deadline`, so a slow API cannot stall `up --all` for long.

Secrets: the token goes only to `https://api.cloudflare.com`, as the client already ensures, and DELETE takes the same path through `request` as GET and POST, with the same origin check and no redirects. No log line or error holds the token or a message text from Cloudflare. Log lines name hostnames and service names, which the route lines already show. They do not print `public_ip`.

### Permissions

`PERMISSIONS` gains `Zone: DNS: Edit`, written in the style of the other entries. Holo names one list for its one token, so the error for a missing token, and the error for a 401 or a 403, name it too.

## Module layout

- `holo-cloudflare`:
  - `client.rs` gains `delete`.
  - New `dns.rs`: a `Record` (`id`, `type`, `name`, `content`, `comment`), and `Client` methods that list the records named `<hostname>`, list the records whose comment starts with a prefix, create a record, and delete one. Query values are percent-encoded, because a stack name may hold any character.
  - `token.rs` gains `has_token(config)`, which reads the token as `Client::new` does, without an error.
- `holo-docker`:
  - `ingress.rs`: `Plan` also returns the services labelled `holo.ingress: direct` (the kept set).
  - New `dns_plan.rs`, pure: from the marker, the routes, the kept set, `public_domain`, `public_ip`, and the listed records, it returns the records to create, the records to delete, and the log lines. All rules above live here and have unit tests.
  - New `dns.rs`: the gate, the client calls with the deadline, and the logs. It turns every error into a warning.
  - `deploy.rs`: `up` calls it after the networks; `down` reads the configuration and calls it in delete-only mode.
- The Caddy template and `caddy_next_steps`: step 3 says that holo creates the records when `public_ip` is set and the token has `Zone: DNS: Edit`, and how to create them by hand otherwise. The template goes to version 2, with a new pinned hash.

Each function keeps a cognitive complexity below 10, returns `anyhow` errors with context, and never panics.

## Risks

- **A list that holo cannot read in full.** The client already fails when paging does not add up. Then holo deletes nothing for that stack.
- **Calls on every `up`.** With a token and `public_ip`, each stack's `up` and `down` cost one zone lookup, one list of marked records, and one list per direct route. Cloudflare allows 1200 requests in 5 minutes, so even `up --all` on a large host stays far below that.
- **The marker is in the zone.** Anyone who can read the zone sees stack and service names. They are already visible as hostnames.
- **A hand-made record with holo's exact marker** counts as holo's. That is the user's choice.
