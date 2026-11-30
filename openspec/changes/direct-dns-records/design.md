# Design: DNS records for direct routes

## Context

`holo docker up` already plans direct routes (`ingress.rs`) from `docker compose config --format json` and writes their Caddy labels. `holo-cloudflare` already has an API client for `holo docker access`. That client:

- sends the token only to `https://api.cloudflare.com`;
- follows no redirect;
- reads every page of a list, and fails when the pages do not add up;
- has a deadline per check.

It has GET and POST only, and `send` treats every method other than POST as GET.

Several hosts, and several stacks on one host, can share one Cloudflare zone. One `holo docker up` sees one stack, and `holo docker up --all` sees one stack at a time. So the rules below only ever look at what one stack owns, and need no state beyond the zone itself.

A service can switch between a direct route (Caddy) and a tunnel route (Dockflare) in both directions, and this must work without the user touching DNS. Dockflare 3.1.6 matters here. Its source shows:

- **It only ever handles CNAMEs.** It looks up, creates, and deletes `CNAME` records only, and it deletes only a `CNAME` whose content is `<its tunnel ID>.cfargotunnel.com`. So it never deletes holo's `A` or `AAAA` record. When its record is already gone, its cleanup counts as done.
- **It tries to create a CNAME once.** That happens when a container with `dockflare.*` labels starts. If an `A`, `AAAA`, or `CNAME` record already holds the name, Cloudflare refuses the `CNAME`, and Dockflare does not try again until it restarts or the user starts a reconciliation in its UI.
- **Its record outlives the container.** When the container of a tunnel route stops, or is recreated without its `dockflare.*` labels, Dockflare keeps the rule and its `CNAME` for its grace period, which is 8 hours by default. Then it deletes both.
- **The tunnel ID is known.** holo's Dockflare template takes the tunnel ID from the `holo env` variable `TUNNEL_ID`.

## Goals

- Create the missing record of each direct route that holo wires.
- Switch a service between a direct route and a tunnel route in both directions, within one `holo docker up`.
- Delete a record only when holo can show that it made the record for this stack, for a service that is no longer direct, pointing at this host.
- Never fail `up` or `down` because of DNS.

## Decisions

### Which commands manage records

Only the `holo docker up` and `holo docker down` commands manage records. They tell the deployment so explicitly. `holo docker access` also deploys a stack, but it manages no records, and `holo docker config` sends no Cloudflare request.

A command manages records when all of these hold:

1. `public_domain` is set;
2. `public_ip` is set;
3. a token is available: `CLOUDFLARE_API_TOKEN` in holo's environment when non-empty, else stored with `holo env`;
4. the stack directory name uses only ASCII letters, digits, `.`, `_`, and `-`.

Otherwise it sends no request. On `up`, if the stack has direct routes, holo logs one `info` line that it does not manage their DNS records, and names what is missing. In every other case it logs at `debug`. The token check shares the token lookup with the client, but it does not use the client's "no token" error, so a missing token stays quiet.

### The marker

Each record holo creates has the comment `holo: stack=<stack> service=<service>`:

- `<stack>` is the stack directory name, so with the rule above the comment is ASCII.
- `<service>` is the Compose service name, which is a lowercase DNS label and the first label of the hostname.

Cloudflare allows 100 characters in a comment on the Free plan, as its page on record attributes states. When the marker is longer, holo warns that it cannot mark the record, names the service, and creates nothing. The user then creates the record by hand.

Cloudflare's comment and name filters ignore case, and holo trusts no filter. Holo checks every listed record again itself:

- the comment must equal a marker exactly, byte for byte;
- the service part must be a DNS label;
- the name must equal the expected name, ignoring ASCII case.

Each list request sends one filter only, so that Cloudflare's default for combining filters does not matter.

### What holo reads

- **Active configuration**: `docker compose … config --format json`, which `up` already reads. From it come:
  - the direct routes holo wires, each with its hostname `<service>.<public_domain>`, for which holo creates records;
  - the tunnel routes holo wires, for which holo removes its own record before the containers start.
- **Kept set**: the services whose label `holo.ingress` is `direct` in `docker compose … --profile * config --format json`. The set comes from its own pass over the labels, whatever holo does with the route. So a service still counts as direct in all of these cases:
  - it has a bad `holo.port`;
  - it has its own `holo.caddy` labels;
  - it has another `network_mode`;
  - it needs `lan_ip`, which is not set;
  - its name is not a DNS label, or another registered stack uses it;
  - it carries a controller label;
  - it is behind a Compose profile that is not active.

Holo deletes records only with a kept set that it read successfully, and only when that output has a `services` object. When the read fails, or `services` is missing or is not an object, holo deletes nothing for that run and warns. Compose always prints `services`, also as `{}` for a stack whose services are all disabled. So such a stack has an empty kept set, and its candidates are deleted. A failed read of the active configuration means holo skips DNS completely, as it skips the host checks.

`down` reads only the kept set. It does not plan routes, writes no ingress file, and logs no route lines, so its `docker compose … down` command stays the same.

### Creating

For each direct route, holo lists the records named `<hostname>` (`name.exact`) and keeps those whose name matches. Only these records count:

- `CNAME` records;
- records of the same type as the one holo would create: `A` for an IPv4 `public_ip`, `AAAA` for an IPv6 one.

A record of the other address family, or of a type such as `TXT` or `MX`, does not block the route. It is logged at `debug`.

Holo then decides from the records that count:

- **A record points here.** One record of the same type has the content `public_ip`, compared as an IP address, with or without a marker. Holo creates nothing.
  - If that record is proxied, holo warns that the direct route needs a DNS-only record.
  - holo warns about each other record that counts, because the name then also points elsewhere.
- **Only this host's tunnel record.** The records that count are one `CNAME` whose content is `<TUNNEL_ID>.cfargotunnel.com`, ignoring ASCII case, and `TUNNEL_ID` is stored with `holo env` or set in holo's environment. That is the record of this host's own Dockflare from the time the service was a tunnel route. Holo deletes it, creates its own record, and logs `info`: `replaced the tunnel record of <hostname> with a direct record`.
  - Dockflare later finds no `CNAME` to delete and drops its rule.
  - If creating fails after the delete, the name has no record until the next `up`, and holo warns.
- **The name points elsewhere.** This covers any other `CNAME`, a `CNAME` while `TUNNEL_ID` is unknown, and a record of the same type with another address. Holo warns that the name points elsewhere and that the route may not reach this host, and creates nothing.
- **No record counts.** Holo creates `{type, name, content: public_ip, ttl: 1, proxied: false, comment: marker}`, where `ttl: 1` means automatic. It logs `info`: `created DNS record <hostname> for <service>` after Cloudflare confirms. If another run creates the name first, the create fails with a warning. Two hosts that create at the same moment can both succeed; both then warn about the other's record on their next `up`.

### Deleting

Holo lists the records whose comment starts with `holo: stack=<stack> service=` (`comment.startswith`). A record is a candidate for deletion only when every one of these holds:

1. its comment is exactly this stack's marker for a service name that is a DNS label;
2. that service is not in the kept set;
3. no other registered stack has a service directory of that name, so a service that moved to another stack on this host keeps its record;
4. its type is `A` or `AAAA`, and it is not proxied;
5. its name equals `<service>.<public_domain>`, ignoring ASCII case;
6. its content is `public_ip`, compared as an IP address.

Two more checks guard each delete:

- **Duplicate stack names.** When another registered stack has the same directory name, holo cannot tell their records apart. It deletes nothing for either stack and warns.
- **Read again before each delete.** Right before a delete, holo reads the record again by its ID (`GET …/dns_records/<id>`) and checks rules 1, 4, 5, and 6 once more. A record that changed in the meantime stays. Cloudflare has no conditional delete, so this narrows the race but cannot close it.

After the delete, holo logs `info`: `deleted DNS record <hostname> of <service>, which is no longer a direct route`. A marked record that fails rule 4, 5, or 6 stays, logged at `debug` only, because another host may run a stack with the same name, and its records point at its own address.

### Switching between Caddy and Dockflare

- **Direct to tunnel.** The service now has `holo.ingress: public` or `private`, and its record is a candidate. Dockflare tries its `CNAME` only once, when the new container starts, so holo deletes the record after `docker compose pull` and right before `docker compose up -d`. If `up -d` then fails, the old container may still run without a record. The next `up` either brings the tunnel route up or, if the label is changed back, creates the record again.
- **Tunnel to direct.** The service now has `holo.ingress: direct`. Its name still has Dockflare's `CNAME` to this host's tunnel, so holo replaces that record, as described under "Creating", right before `up -d`. Dockflare creates no new `CNAME` meanwhile: it does so only when a container with its labels starts, and the new container has none. Without `TUNNEL_ID`, holo warns. The route then works once Dockflare removes its record after its grace period, at the next `up`.

### Order

- `up`:
  1. after the host checks and the networks, before the GHCR login: create the records of names that have none, so that Caddy can get its certificate as soon as it starts;
  2. after `pull`, right before `up -d`: the switches in both directions. Holo deletes the candidates whose service now has a tunnel route, and replaces this host's tunnel records. A failed GHCR login or pull then leaves the old route and its record in place;
  3. after `up -d` succeeds: delete the other candidates.

  If a step fails, holo makes no later DNS change.
- `down`: read the kept set after generating the files, then run `docker compose … down`, and delete the candidates only after it succeeds. `down` never creates a record.

### `--all`

`holo docker up --all` and `down --all` run the stacks one after the other, each with its own marker.

- **Stacks on one host.** A stack deletes only records whose comment names it. A service that moved from stack `a` to stack `b` keeps its record in either order, because of rule 3. Stack `b` sees a record that points here and creates nothing. Once `a` no longer has that service directory, either stack can delete the record when the service stops being direct.
- **Stacks on two hosts.** Two hosts with stacks of the same name never delete each other's records, because each deletes only records that point at its own `public_ip`. Two hosts that run the same direct service name in one zone both want one hostname. The second one warns that the name points elsewhere.

Limits, which the README states:

- two hosts behind one public address, with stacks of the same directory name, can delete each other's records;
- a renamed stack directory, a changed `public_ip`, or a changed `public_domain` leaves the old records for the user to delete.

### Errors and logs

Each Cloudflare error becomes one warning that names the step. Holo goes on with the next record, then with the command. There is one exception: when the stack has no direct services and holo cannot find the zone or list the marked records because of a 401 or a 403, it logs at `debug`. A stack that never used direct routes then stays quiet with a token that lacks `Zone: DNS: Edit`. A timeout or a network error still warns.

The DNS work of one stack shares one deadline of 10 seconds, set with `set_deadline`, so a slow API delays `up --all` by at most 10 seconds per stack.

Secrets:

- The token goes only to `https://api.cloudflare.com`, as the client already ensures.
- `send` takes the method as an enum, so DELETE cannot fall through to GET. DELETE goes through `request` like GET and POST, with the same origin check and no redirects.
- No log line or error holds the token, `public_ip`, or a message text from Cloudflare. Log lines name hostnames and service names, which the route lines already show.

### Permissions

`PERMISSIONS` gains `Zone: DNS: Edit`, which is how the dashboard's token form names it, in the same style as the other entries; the API reference calls it "DNS Write". Holo names one list for its one token, so the error for a missing token, and the error for a 401 or a 403, name it too. The README marks which permission is for DNS records.

## Module layout

- `holo-cloudflare`:
  - `client.rs`: a `Method` enum for `send`, and `delete`.
  - New `dns.rs`: a `Record` (`id`, `type`, `name`, `content`, `proxied`, `comment`), and `Client` methods to:
    - list the records with one name;
    - list the records whose comment starts with a prefix;
    - read one record;
    - create a record;
    - delete one.

    Query values are percent-encoded. The markers are ASCII, so this is a small function without a new dependency.
  - `token.rs`: `Zone: DNS: Edit` in `PERMISSIONS`, and `has_token(config)`, which shares the lookup with `Client::new`.
- `holo-docker`:
  - `ingress.rs`: a pass that returns the services labelled `holo.ingress: direct`, and `Plan` access to the tunnel routes.
  - New `dns_plan.rs`, pure. From the marker, the routes, the kept set, the other stacks' service names, `public_domain`, `public_ip`, `TUNNEL_ID`, and the listed records, it returns:
    - the records to create;
    - the tunnel records to replace;
    - the records to delete before and after `up -d`;
    - the log lines.

    All rules above live here and have unit tests.
  - New `dns.rs`: the gate, the deadline, the client calls in the order above, and the logs. It turns every error into a warning.
  - `deploy.rs`: a mode flag that only the `up` and `down` commands set, and the hooks described in "Order". The kept set is read with `--profile *`.
- The Caddy template and `caddy_next_steps`: step 3 says that holo creates the records when `public_ip` is set and the token has `Zone: DNS: Edit`, and how to create them by hand otherwise. The template goes to version 2, with a new pinned hash.

Each function keeps a cognitive complexity below 10, returns `anyhow` errors with context, and never panics.

## Risks

- **A list that holo cannot read in full.** The client already fails when paging does not add up. Then holo creates and deletes nothing that depends on that list.
- **Calls on every `up`.** With a token and `public_ip`, each stack's `up` costs one zone lookup, one list of marked records, and one list per direct route. Each delete adds one read. Cloudflare allows 1200 requests in 5 minutes.
- **The DELETE answer.** Cloudflare documents it as `{"result": {"id": …}}`. The client requires `success: true`, so the live check confirms the real answer, and holo never needs the ID back.
- **The marker is in the zone.** Anyone who can read the zone sees stack and service names. They are already visible as hostnames.
- **A hand-made record with holo's exact marker** counts as holo's. That is the user's choice.
- **Dockflare changes.** Replacing a tunnel record depends on how Dockflare 3.1.6 handles DNS, as described in "Context". AGENTS.md already requires a recheck of Dockflare's source when its image changes, and this change adds DNS handling to that recheck.
