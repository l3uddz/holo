# Design: DNS records for direct routes

## Context

`holo docker up` already plans direct routes (`ingress.rs`) from `docker compose config --format json` and writes their Caddy labels. `holo-cloudflare` already has an API client for `holo docker access`. That client:

- sends the token only to `https://api.cloudflare.com`;
- follows no redirect;
- reads every page of a list, and fails when the pages do not add up;
- has a deadline.

It has GET and POST only, and `send` treats every method other than POST as GET.

Several hosts, and several stacks on one host, can share one Cloudflare zone. One `holo docker up` sees one stack, and `holo docker up --all` sees one stack at a time. So the rules below only ever look at what one stack owns, and need no state beyond the zone itself.

A service can switch between a direct route (Caddy) and a tunnel route (Dockflare). The source of Dockflare 3.1.6 (`dockflare/app/core/cloudflare_api.py`, `docker_handler.py`, `reconciler.py`) shows how Dockflare handles DNS:

- **It handles `CNAME` records only, at service names.** It never creates, changes, or deletes an `A` or `AAAA` record. Its opt-in email feature manages `MX`, `TXT`, and `_domainkey` records, which do not matter here.
- **It creates a `CNAME` when a container with its labels starts** and its rule is new, changed, or restored. If a `CNAME` to another target holds the name, it overwrites that record with its own tunnel. If an `A` or `AAAA` record holds the name, Cloudflare refuses the `CNAME`. Dockflare does not retry until its next reconciliation.
- **A reconciliation recreates the `CNAME`** of every running container with its labels. One runs 15 seconds after Dockflare starts, on `POST /api/v2/reconcile`, and after some UI actions.
- **Its record outlives the container.** When the container of a tunnel route stops, or is recreated without its labels, Dockflare keeps the rule and its `CNAME` for its grace period, which is 8 hours by default. Then it deletes the `CNAME`, but only if it points at its own tunnel. If the record is already gone, Dockflare treats the cleanup as done.

## Goals

- Create the missing record of each direct route that holo wires.
- Make a switch from a direct route to a tunnel route work in one `holo docker up`.
- For a switch from a tunnel route to a direct route, tell the user what to do.
- Delete a record only when holo can show that it made the record for this stack, for a service that is no longer direct, pointing at this host.
- Never fail `up` or `down` because of DNS.

## Decisions

### Which commands manage records

Only the `holo docker up` and `holo docker down` commands manage records. They tell the deployment so explicitly. `holo docker access` also deploys a stack, but it manages no records, and `holo docker config` sends no Cloudflare request.

A command manages records when all of these hold:

1. `public_domain` is set;
2. `public_ip` is set;
3. a token is available: `CLOUDFLARE_API_TOKEN` in holo's environment when non-empty, else stored with `holo env`;
4. the stack directory name uses only ASCII letters, digits, `.`, `_`, and `-`;
5. every registered stack whose directory name equals the stack's marker name, as stored or after canonicalization, is this stack: both paths canonicalize, to the same directory. An entry with that name whose path cannot be canonicalized, for example a missing directory, also fails the check. The marker name is the name of the path as given, so a symlink counts by its own name. The registry is always readable here: holo refuses to start with a configuration file it cannot parse. Holo checks this condition last. When it fails, holo warns once that another stack has this name, logs no `info` line, and sends no request.

Otherwise it sends no request. On `up`, if the stack has direct routes, holo logs one `info` line that it does not manage their DNS records, and names what is missing, except when condition 5 fails, which warns instead. In every other case it logs at `debug`. The token check shares the token lookup with the client, but it does not use the client's "no token" error, so a missing token stays quiet.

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

- **The active configuration**: `docker compose … config --format json`, which `up` already reads. From it come:
  - the direct routes holo wires, each with its hostname `<service>.<public_domain>`;
  - the tunnel routes holo wires, with their hostnames;
  - the services in it.
- **The kept set**: the services whose label `holo.ingress` is `direct` in `docker compose … --profile * config --format json`. The set comes from its own pass over the labels, whatever holo does with the route. So a service still counts as direct in all of these cases:
  - it has a bad `holo.port`;
  - it has its own `holo.caddy` labels;
  - it has another `network_mode`;
  - it needs `lan_ip`, which is not set;
  - its name is not a DNS label, or another registered stack uses it;
  - it carries a controller label;
  - it is behind a Compose profile that is not active.

Holo deletes records only when it read the kept set successfully, and only when that output has a `services` object. When the read fails, or `services` is missing or is not an object, holo deletes nothing for that run. It still lists the marked records, only to choose the log level: it warns when the stack has marked records, else it logs at `debug`, because `--profile *` fails for some stacks with an incomplete template service behind a profile. Compose always prints `services`, also as `{}` for a stack whose services are all disabled, so such a stack has an empty kept set, and its candidates are deleted. When the active configuration cannot be read, holo skips DNS completely, as it skips the host checks. The deployment keeps that outcome apart from a configuration that it read and that has no routes. Only the second one lets holo delete records.

"The stack has direct services" means that the kept set, or the active configuration's direct routes, is not empty.

`down` reads only the kept set. It does not plan routes, writes no ingress file, and logs no route lines, so its `docker compose … down` command stays the same.

### Creating

For each direct route, holo lists the records named `<hostname>` (`name.exact`) and keeps those whose name matches. Only these records count:

- `CNAME` records;
- records of the same type as the one holo would create: `A` for an IPv4 `public_ip`, `AAAA` for an IPv6 one.

A record of the other address family, or of a type such as `TXT` or `MX`, does not block the route. It is logged at `debug`.

Holo then decides from the records that count:

- **A record points here.** A record of the same type has the content `public_ip`, compared as an IP address, with or without a marker. Holo creates nothing.
  - If that record is proxied, holo warns that the direct route needs a DNS-only record.
  - Holo warns about each other record that counts, because the name then also points elsewhere.
- **The name points elsewhere.** This means a `CNAME`, or a record of the same type with another address. Holo warns that the name points elsewhere and that the route may not reach this host, and creates nothing.
  - For a `CNAME` whose content ends in `.cfargotunnel.com`, the warning adds: "if this is Dockflare's record from a tunnel route, delete the rule in Dockflare or wait for its grace period, then run `holo docker up` again".
- **No record counts.** Holo creates `{type, name, content: public_ip, ttl: 1, proxied: false, comment: marker}`, where `ttl: 1` means automatic. It logs `info`: `created DNS record <hostname> for <service>` after Cloudflare confirms.
  - If another run creates the name first, the create fails with a warning.
  - Two hosts that create the name at the same moment can both succeed. Both then warn about the other's record on their next `up`.

### Deleting

Holo lists the records whose comment starts with `holo: stack=<stack> service=` (`comment.startswith`). A record is a candidate for deletion only when every one of these holds:

1. its comment is exactly this stack's marker, for a service name that is a DNS label;
2. that service is not in the kept set, and holo wires no direct route for it in this run;
3. no other registered stack has a service directory of that name, so that a service that moved to another stack on this host keeps its record. Holo reads each other registered stack strictly: its directory must exist, every entry must be readable, and it must have a service or a base `compose.yml`, as `holo stack add` requires. When one cannot be read, holo deletes nothing. It warns when the stack has records that pass every other rule, else it logs at `debug`;
4. its type is `A` or `AAAA`, and it is not proxied;
5. its name equals `<service>.<public_domain>`, ignoring ASCII case;
6. its content is `public_ip`, compared as an IP address.

Two more checks apply before any delete:

- **The stack itself.** When the stack's own strict read fails, or it has no service and no base `compose.yml`, for example an empty mount point, holo deletes nothing. It warns when the stack has records that pass every other rule, else it logs at `debug`.
- **Read again before each delete.** Right before a delete, holo reads the record again by its ID (`GET …/dns_records/<id>`). The record must still have exactly the comment and the name it had in the list, and meet rules 4 and 6. A record that changed in the meantime stays, also one that now carries the marker of another service. Cloudflare has no conditional delete, so this narrows the race but cannot close it.

After the delete, holo logs `info`: `deleted DNS record <hostname> of <service>, which is no longer a direct route`.

When a record fails rule 3, holo keeps it and logs `info`. When the read again shows a change, holo keeps the record and logs `info` that it changed. When it fails rule 4, 5, or 6, holo keeps it and logs at `debug` only: another host may run a stack with the same name, and its records point at its own address.

Holo never deletes a record that it did not mark for this stack, and never changes a record's type, name, or content.

### Services that moved between stacks

When a service moves from stack `a` to stack `b` on this host, its record still carries `a`'s marker:

- `a` keeps it, because of rule 3;
- `b` sees a record that points here, and creates nothing.

Holo never changes the marker. `a` deletes the record only once no other registered stack has a service directory of that name. Holo names stacks by their directory name here, never by the name they are registered under.

When `b` later switches the service to a tunnel route, `a`'s record blocks Dockflare. Holo then warns, as described under "Switching". The user deletes the record by hand, then restarts the service. Rule 3 compares service directory names with Compose service names. A directory that holds services with other names, such as a template with several services, does not protect their records. When such a service moves and `a` runs first, `a` deletes the record and `b` creates a new one: the name is gone for a moment, and resolvers may cache that.

### Switching between Caddy and Dockflare

- **Direct to tunnel.** The service now has another `holo.ingress`, or its own `dockflare.*` labels, and its record is a candidate. Dockflare creates its `CNAME` when the new container starts, so holo deletes every candidate whose service is in the active configuration right before `docker compose up -d`. Holo logs `info`: `deleted DNS record <hostname> of <service>, which is no longer a direct route`. When the service has a tunnel route or its own `dockflare.*` labels, the line adds `; if <service> is not recreated, restart it or start a reconciliation in Dockflare`. After such a switch, run `holo docker up` before `holo docker access`: only `up` deletes the record, and the README says so.
  - If the read again or the delete fails or runs out of time, holo warns that it could not delete the record. The Dockflare fix (delete it, then restart `<service>` or start a reconciliation in Dockflare) appears once. When the list or the read again confirms the record as a blocker of a tunnel route that holo wires, the blocked-tunnel warning gives it. Otherwise, when the service has a tunnel route or its own `dockflare.*` labels, this warning gives it. A service with neither a tunnel route nor its own `dockflare.*` labels gets no Dockflare text.
  - If `up -d` fails after the delete, the next successful `up` starts the new container, and Dockflare creates its record then.
- **Tunnel to direct.** The service now has `holo.ingress: direct`. Its name may still hold Dockflare's `CNAME`. Holo never changes that record: it may belong to a rule that holo cannot see, such as one added by hand in Dockflare, a path rule, or another host on the same tunnel. Holo warns with the hint described under "Creating", and creates its record on the first `up` after the `CNAME` is gone. A direct route has no Cloudflare Access, and the README says so.
- **Tunnel routes blocked by an address record.** In phase 1, for each tunnel route holo wires, holo lists the records at its hostname. After phase 2, holo warns about each `A` or `AAAA` record there that may still hold the name, judged by holo's latest look at it: one it kept, one it read again and found changed but still an `A` or `AAAA` record at the name, and one whose read again or delete failed or ran out of time. A record that the read again shows gone (404), at another name, or of another type gets no warning. The warning says that the record blocks Dockflare's `CNAME`, and tells the user to delete it, then restart `<service>` or start a reconciliation in Dockflare. This covers:
  - records made by hand, as the Caddy template asked for until now;
  - another stack's record;
  - a record that changed between the phases;
  - a delete that failed or ran out of time.

  A service with its own `dockflare.*` labels gets no tunnel route from holo, so holo does not know its hostname and does not check it, as with own `holo.caddy` labels. The README states this limit.

### Order

`up` has three DNS phases:

1. **After the host checks and the networks, before the GHCR login.** Holo reads the kept set (`--profile *`), creates the records of names that have none, and lists the records at the tunnel routes' names. Caddy can then get its certificate as soon as it starts.
2. **After `pull`, right before `up -d`.** Holo deletes the candidates whose service is in the active configuration. These are the switches to a tunnel route, and services that are no longer routed. Then it warns about blocked tunnel routes.
3. **After `up -d` succeeds.** Holo deletes the other candidates: removed and disabled services.

If a step fails, holo runs no later DNS phase. A failed login or pull leaves every record in place. A failed `up -d` after phase 2 is the one case where a deleted record and a failed step meet, as described under "Switching".

`down` reads the kept set after generating the files, then runs `docker compose … down`. It deletes the candidates only after that succeeds, and never creates a record.

### `--all`

`holo docker up --all` and `down --all` run the stacks one after the other, each with its own marker.

- **Stacks on one host.** A stack deletes only records whose comment names it. A service that moved between stacks keeps its record in either order.
- **Stacks on two hosts.** Two hosts with stacks of the same name never delete each other's records, because each deletes only records that point at its own `public_ip`. Two hosts that run the same direct service name in one zone both want one hostname. The second one warns that the name points elsewhere.

Limits, which the README states:

- Two hosts behind one public address, with stacks of the same directory name, can delete each other's records.
- An unregistered stack that created records, and a stack registered later with the same directory name, share the marker. So do two unregistered stacks with one directory name. Compose already gives such stacks one project name.
- A service that moved to an unregistered stack loses its record until that stack's next `up`.
- The record of a moved service that is disabled in the new stack stays through `down`, because rule 3 protects it.
- Two hosts behind one public address, with stacks of the same directory name, also see each other's records as their own on a switch to the tunnel.
- A stack without a base `compose.yml` whose last service directory is removed counts as empty, so holo deletes nothing and its records stay.
- A renamed stack directory, a changed `public_ip`, or a changed `public_domain` leaves the old records for the user to delete.
- Dockflare overwrites any `CNAME` at the name of a tunnel route, including one that points at another host's tunnel.

### Errors and logs

Each Cloudflare error becomes one warning that names the step. Holo goes on with the next record, then with the command.

There is one exception. When the stack has no direct services, a 401 or 403 is logged at `debug`. This applies only to the zone lookup and the list requests. It is a logging choice: a stack with tunnel routes only would otherwise warn on every `up` with an Access-only token. Such a token can still hide old records of holo's, for example after the token was replaced. A timeout, a network error, and every error in a read, a create, or a delete still warn.

Each DNS phase of one stack has its own deadline of 10 seconds, set with `set_deadline` when the phase starts and cleared when it ends. Time spent in `docker` does not count. A slow API therefore delays `up` by at most 30 seconds per stack.

Secrets:

- The token goes only to `https://api.cloudflare.com`, as the client already ensures.
- `send` takes the method as an enum, so DELETE cannot fall through to GET. It goes through `request` like GET and POST, with the same origin check and no redirects.
- No log line or error holds the token, `public_ip`, or a message text from Cloudflare. Log lines name hostnames and service names, which the route lines already show.

### Permissions

`PERMISSIONS` gains `Zone: DNS: Edit`. That is how the dashboard's token form names it, in the same style as the other entries; the API reference calls it "DNS Write". Holo names one list for its one token, so the error for a missing token, and the error for a 401 or a 403, name it too. The README marks which permission is for DNS records.

## Module layout

- `holo-cloudflare`:
  - `client.rs`: a `Method` enum for `send`, with `delete`.
  - New `dns.rs`: a `Record` (`id`, `type`, `name`, `content`, `proxied`, `comment`), and `Client` methods to:
    - list the records with one name;
    - list the records whose comment starts with a prefix;
    - read one record;
    - create a record;
    - delete a record.

    Query values are percent-encoded. The markers are ASCII, so this is a small function without a new dependency.
  - `token.rs`: `Zone: DNS: Edit` in `PERMISSIONS`, and `has_token(config)`, which shares the lookup with `Client::new`.
- `holo-docker`:
  - `ingress.rs`: a pass that returns the services labelled `holo.ingress: direct`, and `Plan` access to the tunnel routes and their hostnames.
  - New `dns_plan.rs`, pure. From these inputs:
    - the marker, the routes, the kept set, the active services, and the services with their own `dockflare.*` labels;
    - whether the stack itself could be read;
    - for each other registered stack, the file name of its path and its service directory names, or that it could not be read;
    - `public_domain`, `public_ip`, and the listed records;

    it returns the records to create, the records to delete in phases 2 and 3, the tunnel routes to check, and the log lines. A second pure function takes the records listed at the tunnel routes' names and the outcomes of phase 2, joins them by record ID with the latest look winning, and returns the blocked-tunnel warnings. A record seen only through a phase-2 read again, because the list of its tunnel name failed, counts too. All rules above live here and have unit tests.
  - New `dns.rs`: the gate, the deadline per phase, the client calls in the order above, and the logs. It turns every error into a warning.
  - `stacks.rs`: a strict read of the stack itself and of the other registered stacks. It returns, for each, its directory name and service directory names, or that it cannot be read. It also returns whether another registered stack has the marker name as its directory name.
  - `deploy.rs`: a DNS mode that is off in `Deployment::new` and that only the `up` and `down` commands turn on, the `--profile *` read of the kept set, and the hooks described in "Order".
- The Caddy template and `caddy_next_steps`: step 3 says that holo creates the records when `public_ip` is set and the token has `Zone: DNS: Edit`, and how to create them by hand otherwise. The template goes to version 2, with a new pinned hash.

Each function keeps a cognitive complexity below 10, returns `anyhow` errors with context, and never panics.

## Risks

- **A list that holo cannot read in full.** The client already fails when paging does not add up. Then holo creates and deletes nothing that depends on that list.
- **Calls on every `up`.** With a token and `public_ip`, each stack's `up` costs:
  - one zone lookup;
  - one list of marked records;
  - one list per direct or tunnel route;
  - one read for each delete.

  Cloudflare allows 1200 requests in 5 minutes.
- **The DELETE answer.** Cloudflare documents it as `{"result": {"id": …}}`, but the client requires `success: true`. The live check confirms the real answer, and holo never needs the ID back.
- **The marker is in the zone.** Anyone who can read the zone sees stack and service names. They are already visible as hostnames.
- **A hand-made record with holo's exact marker** counts as holo's. That is the user's choice.
- **Dockflare changes.** The switch to a tunnel route depends on how Dockflare 3.1.6 handles DNS, as described in "Context". AGENTS.md requires a recheck of Dockflare's source when its image changes. This change adds the DNS behaviour above to that recheck.
