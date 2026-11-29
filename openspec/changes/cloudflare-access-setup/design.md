# Design

## Context

See proposal.md for the motivation. Constraints that shape the approach:

- `holo-update` has the only HTTPS client (`crates/holo-update/src/github.rs`).
  It is ureq 3 with rustls (`ring`), the system's CA certificates, no
  redirects followed by ureq, error statuses returned as responses, and
  connect and global timeouts. A debug-only test API variable allows plain
  HTTP to loopback hosts.
- `holo-update` depends on `holo-docker`. #6 will create DNS records during
  `holo docker up`, so `holo-docker` must depend on the Cloudflare client, and
  the shared HTTPS code must sit below both.
- `holo docker override` (`overrides.rs`) already writes labels to
  `compose.local.yml` and checks the stack afterwards. `Deployment::up`
  (`deploy.rs`) is `holo docker up`. `managed::inspect` reads the
  `# holo-template:` header. `lib.rs` picks one stack for the commands that
  change files.
- The Dockflare template names the container after the service
  (`container_name: "__NAME__"`), so `docker stop <service>` stops the UI.
- What the live run of #29 on the test host showed:
  - The token failed the user verification endpoint and passed the account
    endpoint.
  - The group `authenticated-default` forces the one-time PIN and overrides
    the IdP labels.
  - The labels `access.policy=custom` with `custom_rules` and `allowed_idps`
    produced the wanted app: a Google-only login for the owner.
  - The test host's DNS lookups flap.
- Dockflare 3.1.6 behaves as follows. Its source shows each point; the live
  run confirmed the last one.
  - An unknown group makes it delete its own app and still publish the route
    (fail-open).
  - An empty `dockflare.access.groups` counts as unset.
  - An empty `allowed_idps` is dropped rather than cleared.
  - It sends `custom_rules` as the app's `policies`, unchanged.
  - It names its app `DockFlare-<hostname>`.

## Goals / Non-Goals

**Goals:**

- One HTTPS agent for holo, shared by the GitHub and Cloudflare clients, with
  each client keeping its own rules for redirects, tokens and origins.
- A Cloudflare client that #6 can extend with DNS calls without changing
  what exists.
- A command that cannot leave the UI open: every path ends either verified,
  or with the UI stopped, or with an error saying the backstop protects it.

**Non-Goals:**

- No retries or backoff for rate limits. A 429 is an error.
- No handling of zone-level Access apps (see Risks).
- No prompt to pick emails or login methods. The flags carry them, which keeps
  the command scriptable.

## Decisions

### 1. Crates and modules

- **`crates/holo-http`** (new): the shared transport. `lib.rs` exposes:
  - `agent(direct)`, the code moved from `github.rs`;
  - `check_transport(uri, loopback_http, what)`, which names the service in
    its error;
  - `is_loopback(host)`;
  - `test_origin(var, value)`, the parser for a debug-only test address;
  - `describe(err)`;
  - `Secret`, a string with a redacted `Debug`.

  The constant `LOOPBACK_HTTP` (`cfg!(debug_assertions)`) moves too.
  `github.rs` keeps its redirect handling, `Origin`, `Accept`, rate limits
  and release parsing, and imports the rest. Its tests and
  `crates/holo/tests/update.rs` stay unchanged and must pass. They prove that
  nothing changed.
- **`crates/holo-cloudflare`** (new): the Cloudflare API client and the access
  probe. It does not depend on `holo-docker`. Its modules:
  - `client.rs`: `Client`, which holds the token, the API origin and the agent.
    It has `get` and `post` methods, each one URL. It parses the
    `{success, errors, result, result_info}` envelope and pages through lists.
  - `token.rs`: reads the token from the environment, then
    `config.variable("CLOUDFLARE_API_TOKEN")`, and holds the permission list
    used in the error that reports a missing token.
  - `zones.rs`: finds a zone by walking up `public_domain`. It returns
    `Zone { id, name, status, account_id }`, with the account taken from the
    zone object's `account.id`. It also holds `verify(account_id)`, which
    falls back to the user endpoint.
  - `access.rs`: the types `App`, `Destination`, `Policy`, `Rule`, `Provider`
    and `NewApp`, and the calls `apps(account)`, `providers(account)` and
    `create_app(account, &NewApp)`.
  - `probe.rs`: `probe(url) -> Probe`, which returns `Access`, `Open` (with
    the status, and `Location` when it is on the same host), or `Retry`
    (with a short reason). It sends no token and uses a non-direct agent.
- **`crates/holo-docker/src/access.rs`** (new): the `holo docker access`
  subcommand. It wires the flow together: checks, plan, confirmations,
  changes, verification. Pure decisions live in
  **`crates/holo-docker/src/access_plan.rs`**:
  - classifying each app against the hostname;
  - choosing or rejecting the backstop;
  - checking Dockflare's app;
  - building the five label values;
  - validating and masking emails.

  These are pure functions over the client's types, so most of the logic is
  unit-tested without HTTP.
- `overrides.rs` gains a `pub(crate)` entry that applies label edits given as
  key and value pairs. It shares `apply_flags` with the CLI, so the
  write-then-check-then-rollback path is reused, not copied. `access.rs` uses
  it, and uses `Deployment::up`. `Deployment` gains `stop(service)`, which runs
  `docker stop <service>` through `exec.rs`.

Alternative rejected: the client as a module inside `holo-docker`. That would
work for #35 and #6. However, #35's owner comment asks for its own crate, and a
crate keeps the token code apart from the Compose code. A `holo cloudflare`
top-level command was also rejected. The command needs stack selection,
overrides and deployment, which all live in `holo-docker`, and it acts on one
template service, like `override`.

### 2. Token handling

`Secret` wraps the token. Only `client.rs` reads it, to build the
`Authorization: Bearer` header, so the token never reaches a log or an error.
`check_transport` runs before every request. An API answer with a 3xx status
becomes an error that names only the request (such as `listing Access
applications`), not the URL. Errors from Cloudflare are summarized from the
envelope: the status, and up to three `code: message` pairs, each message cut
to 200 characters. The body is read with a 1 MiB limit, the limit
`github.rs` uses. The probe is a separate request with no token.

Proxy use follows `github.rs`: a test origin uses a direct agent that ignores
proxy variables. The real API and the probe honor them.

The token is exported to `docker compose` and plugins like any variable of
`holo env`. This is what `holo env` already does, for example with
`GITHUB_TOKEN`, so the README says so.

### 3. Requests and response fields

| Purpose | Request | Fields read |
|---|---|---|
| Find the zone | `GET /zones?name=<candidate>` | `id`, `name`, `status`, `account.id` |
| Verify the token | `GET /accounts/{a}/tokens/verify`, then `GET /user/tokens/verify` | `status` |
| List the apps | `GET /accounts/{a}/access/apps?page=N&per_page=50` | `id`, `name`, `type`, `domain`, `self_hosted_domains`, `destinations[].{type,uri}`, `allowed_idps`, `policies[].{name,decision,include}` |
| List the login methods | `GET /accounts/{a}/access/identity_providers?page=N&per_page=50` | `id`, `name`, `type` |
| Create the backstop | `POST /accounts/{a}/access/apps` | `id`, `name` |

- Lists are read until `result_info.page >= result_info.total_pages`. A
  list without `result_info` is one page. holo stops after 100 pages.
- `include` is reduced to `Rule::Email(String)`, `Rule::Everyone` or
  `Rule::Other(kind)`. `exclude` and `require` are not read: they can only
  narrow access, never widen it.
- The backstop body:

  ```json
  {
    "name": "holo backstop *.<public_domain>",
    "type": "self_hosted",
    "domain": "*.<public_domain>",
    "destinations": [{ "type": "public", "uri": "*.<public_domain>" }],
    "allowed_idps": ["<id>"],
    "session_duration": "24h",
    "app_launcher_visible": false,
    "policies": [{
      "name": "holo-owner",
      "decision": "allow",
      "include": [{ "email": { "email": "<email>" } }]
    }]
  }
  ```

  An inline policy creates a policy that belongs to this app only, so no
  shared policy is edited. The test host's backstop was created this way.

Sol is asked to check these shapes against Cloudflare's API documentation.
The fields come from one account.

### 4. Classification

Each app other than a `bookmark` app yields destinations of the form
`(host pattern, path)`. Each one is compared with the hostname `H` and the
backstop pattern `W = *.<public_domain>`:

| Destination | Meaning |
|---|---|
| host = `H`, no path | an exact app. Accepted only when named `DockFlare-H`; otherwise holo stops |
| host = `H` with a path, or host = `W` with a path | a path app: holo stops |
| host = `W`, no path | a backstop candidate |
| another pattern that matches `H` | another wildcard: holo stops |
| no match | ignored |

Patterns match case-insensitively, and `*` matches characters other than a
dot. Two or more backstop candidates also stop holo. A candidate is accepted
only if none of its policies has `bypass` or `non_identity` or includes
`everyone`. An app that has no policies is not a valid backstop either.

### 5. Flow and states

1. **Local checks**, with no request: the arguments, the stack, the service,
   the managed `dockflare` header, `public_domain`, the local
   `dockflare.hostname` and `dockflare.service` labels, and the token.
2. **API checks**: the zone, the verification, the apps, the providers. Then
   the plan, a list of steps (`CreateBackstop`, `WriteLabels`, `Deploy`),
   each one present only when needed. `Deploy` is needed when the labels
   change. When the plan is empty, the route is already on, so only the
   verification runs.
3. **`--check`**: holo logs the plan and stops. When the plan is empty, holo
   first runs the verification, but never stops a container.
4. **Confirmation**: when stdin is not a terminal and `--yes` is not given, and
   the plan is not empty, holo fails before step 5. Each step asks on its own.
   A "no" fails with the list of steps already done.
5. **Changes**, in order: backstop, labels, deploy.
6. **Verification**: the login check, then the app check. The outcomes:
   - pass: exit 0;
   - fail: `docker stop <service>`, then an error;
   - out of time: an error, with the service left running.

   Running out of time keeps the service running for a reason. Holo only gets
   there after the backstop was found or created and the labels name only the
   given emails. A login check that runs out of time means the route is not
   reachable, so it is not open either. An app check that runs out of time
   means only the backstop covers the route, and the backstop asks for a
   login.

The timings (5 seconds between polls, 3 minutes for the login check and 2 for
the app check) live in one `Timing` struct. Unit tests use zero durations.
The end-to-end tests use fakes that answer at once.

### 6. Prompts

A `Confirm` trait has two implementations: `Terminal`, which writes to stderr
and reads a line from stdin, and `Yes`. `access.rs` takes `&mut dyn Confirm`,
so unit tests can script the answers. Terminal detection uses
`std::io::IsTerminal` on stdin, like `holo env set`.

### 7. Labels and quoting

The values are built in code: the JSON comes from `serde_json`, and the
emails are validated first. The validation rejects `$`, quotes, whitespace and
non-ASCII characters. So no value can trigger Compose interpolation, and
`local_yaml::quote` writes it safely. Before writing, holo compares the five
values with the file's current ones. That gives the skip of the "labels
already set" requirement.

### 8. Logging

- `info!` logs each check result and each step.
- `debug!` logs each request's purpose and status, with no URL query values
  beyond the zone candidate, which is the user's own domain.
- `warn!` logs a backstop that is reused.
- Emails are logged only through `mask_email`.
- Provider configs are never parsed, so they cannot reach a log.

## Risks / Trade-offs

- **Dockflare's behavior.** The design relies on Dockflare 3.1.6 passing
  `custom_rules` through unchanged and naming its app `DockFlare-<hostname>`.
  If a future Dockflare changes either, the app check fails. holo then stops
  the UI, which is safe. The README says to run `--check` again after a
  Dockflare image update.
- **Zone-level Access apps are not listed.** Listing them needs a
  zone-scoped Access permission. Such apps are rare. The login check catches
  one that opens the UI, but not one that admits too many people. The README
  says so.
- **The backstop changes access for other subdomains.** Every first-level
  subdomain without its own app now asks for a login. The question says so
  before the backstop is created, and so does the README.
- **Inconclusive checks on hosts with flapping DNS.** The time-out error
  names `--check`, and `--check` repeats only the verification.
- **Emails in `compose.local.yml`.** The file is local to the host. The spec
  says this, and the README says so too.

## Migration Plan

Nothing to migrate. Existing routes turned on by hand keep working. Running the
command on one rewrites its five labels after a confirmation. Rollback: remove
the labels with `holo docker override <name> --unset-label ...`. Remove the
backstop in the Cloudflare dashboard.
