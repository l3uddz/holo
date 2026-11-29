# Design

## Context

See proposal.md for the motivation. Constraints that shape the approach:

- **The existing client.** `holo-update` has the only HTTPS client. It uses ureq 3 with rustls (`ring`) and the system's CA certificates. ureq follows no redirects, error statuses come back as responses, and requests have connect and global timeouts. A debug-only test API variable allows plain HTTP to loopback hosts. Task 1.1 moved that transport into `holo-http`.
- **Crate dependencies.** `holo-update` depends on `holo-docker`. #6 will create DNS records during `holo docker up`, so `holo-docker` must depend on the Cloudflare client, and the shared HTTPS code must sit below both.
- **Code to reuse in `holo-docker`:**
  - `holo docker override` (`overrides.rs`) writes labels to `compose.local.yml`, checks the stack, and rolls back on failure.
  - `Deployment::up` (`deploy.rs`) is `holo docker up`. It can fail after it started containers, for example at `docker image prune`.
  - `managed::inspect` reads the `# holo-template:` header and whether the body was edited.
  - `lib.rs` picks one stack for the commands that change files.
- **What the live run of #29 showed on the test host:**
  - The token failed the user verification endpoint and passed the account endpoint.
  - The group `authenticated-default` forces the one-time PIN and overrides the IdP labels.
  - The labels `access.policy=custom` with `custom_rules` and `allowed_idps` gave the wanted app: a Google-only login for the owner.
  - The host's DNS lookups flap.
- **Dockflare 3.1.6, from its tagged source and the live run.** Sol checked `docker_handler.py` and `access_manager.py`.
  - `custom` with non-empty `custom_rules` sends the parsed JSON unchanged as the app's `policies`.
  - `allowed_idps` is a list of IDs separated by commas.
  - The default app name is `DockFlare-<hostname>`.
  - An empty plural `access.groups` falls back to the singular `access.group`.
  - Indexed labels (`dockflare.0.*`) add more routes, and `access.name` renames the app.
  - A policy override in Dockflare's UI skips label reconciliation.
  - Dockflare finds and adopts an existing app by domain.
  - An unknown group makes Dockflare delete its app and still publish the route.
- **Cloudflare API fields.** These come from the API reference pages for listing and creating apps, listing an app's policies, and the organization:
  - `destinations[]`: each entry has a `type` (`public` and others), a `uri`, and `overrides[]`. Each override has a `behavior` (`public`) and a `path_pattern`.
  - The app has `options_preflight_bypass`, `domain` and a `type`. The `type` enum includes `self_hosted`, `bookmark`, `end_user` and others. `self_hosted_domains` is deprecated, and ignored when `destinations` is set.
  - Lists take `page` and `per_page`. Apps and policies exist at `/accounts/{id}/…` and `/zones/{id}/…`.
  - `GET …/access/apps/{app_id}/policies` returns the app's own and its reusable policies. Each has a `decision` (`allow`, `deny`, `non_identity`, `bypass`), and `include`, `exclude` and `require` lists of rules such as `{"email":{"email":…}}` and `{"everyone":{}}`.
  - `GET …/access/organizations` returns `auth_domain`, such as `team.cloudflareaccess.com`.
  - Creating an app accepts inline policies.

## Goals / Non-Goals

**Goals:**

- One HTTPS agent for holo, shared by the GitHub and Cloudflare clients, with each client keeping its own rules for redirects, tokens and origins.
- A Cloudflare client that #6 can extend with DNS calls without changing what exists.
- Fail closed. Every run that changed something ends in one of two states:
  - verified;
  - the UI stopped, with `compose.local.yml` restored and an error.

**Non-Goals:**

- No retries or backoff for rate limits. A 429 is an error.
- No prompt to pick emails or login methods. The flags carry them, so the command can be scripted.
- No adoption of an exact-host app that this host did not already route.
- No reading of the resolved Compose configuration. A hand-written stack `compose.yml` that adds `dockflare.*` labels to the service is a stated limit (see Risks).

## Decisions

### 1. Crates and modules

- **`crates/holo-http`**, done in task 1.1:
  - `agent(direct)`;
  - `Origin`;
  - `Secret`, with a redacted `Debug` and `expose()`;
  - `check_transport(uri, loopback_http, what)`;
  - `is_loopback`;
  - `test_origin(var, value)`;
  - `describe(err)`;
  - `LOOPBACK_HTTP`.
- **`crates/holo-cloudflare`** (new): the API client and the probe. It does not depend on `holo-docker`. Its public interface is the named calls below, with no general `get` or `post`.
  - `client.rs`: `Client` holds the `Secret`, the API `Origin` and the agent. Each private request builds its URL from that fixed origin and a path. It checks that the URL's `Origin` equals the API origin before it adds the token. It parses the `{success, errors, result, result_info}` envelope, and pages through lists with the completeness rules of the "Complete lists" requirement.
  - `token.rs`: reads `CLOUDFLARE_API_TOKEN` from the environment, then with `config.variable`. It holds the permission list, the single source for every error that names permissions.
  - `zones.rs`: `zone_for(hostname)` walks from the hostname up to two labels. It returns `Zone { id, name, status, account_id }`. `verify(account_id)` falls back to the user endpoint.
  - `access.rs`: the types `App`, `Destination`, `Override`, `Policy`, `Rule` and `Provider`, and these calls:
    - `apps(scope)`, where `Scope` is an account or a zone;
    - `policies(scope, app_id)`;
    - `providers(account)`;
    - `auth_domain(account)`;
    - `create_backstop(account, &Backstop)`.
  - `probe.rs`: `probe(url, auth_domain) -> Probe`. It returns `Access`, `Open(status)`, or `Retry(reason)`. It sends no token, follows no redirect, and never logs `Location`.
- **`crates/holo-docker/src/access_plan.rs`** (new), pure functions:
  - `mask_email` and email validation;
  - provider selection;
  - classifying each app against the hostname;
  - `admits_only(policies, emails)`;
  - the backstop decision;
  - the ownership rule for Dockflare's app;
  - the five label values, and the check of the local `dockflare.*` labels.
- **`crates/holo-docker/src/access.rs`** (new): the `holo docker access` subcommand. It runs the flow in section 5 as small fallible functions: `local_checks`, `api_checks`, `confirm`, `create_backstop`, `write_and_deploy`, `verify`, `fail_closed`. Each one stays below the complexity limit.
- **`overrides.rs`** gains a `pub(crate)` entry that applies label edits given as key and value pairs, through the same path as `apply_flags`. That path writes, checks, and rolls back. It also reads the service's current local labels, which `access.rs` needs for the comparison and the ownership rule.
- **`deploy.rs`** gains `Deployment::stop(service)`, which runs `docker compose … stop <service>` with the stack's usual `-f` arguments.

Alternatives rejected:

- **The client as a module of `holo-docker`.** #35's scope comment asks for its own crate, and a crate keeps the token code apart from the Compose code.
- **A top-level `holo cloudflare` command.** The command needs stack selection, overrides and deployment, which all live in `holo-docker`. It also acts on one template service, as `override` does.

### 2. Token and data handling

- **The token.** Only `client.rs` calls `Secret::expose`, for the `Authorization` header. The origin check runs on every request. A 3xx answer from the API is an error that names only the request, such as `listing Access applications of the account`.
- **API errors.** An error is built from the request name, the status, and up to five numeric `errors[].code` values. Cloudflare's message text is never shown, because it may carry emails. A 401 or a 403 adds the permission list. Bodies are read with a 1 MiB limit.
- **Proxies.** These follow `github.rs`: a test origin uses a direct agent that ignores proxy variables, while the real API and the probe honor them.
- **The token in child processes.** It is exported to `docker compose` and plugins like any other `holo env` variable. This keeps the stack-env contract, which `GITHUB_TOKEN` already follows, and #6's Caddy setup may want the variable. The README says so.
- **Parsing.** Each response is reduced to the fields in section 3. A provider's `config` is never parsed. An email reaches a log only through `mask_email`.

### 3. Requests and the fields read

| Purpose | Request | Fields read |
|---|---|---|
| Zone | `GET /zones?name=<candidate>` | `id`, `name`, `status`, `account.id` |
| Verify | `GET /accounts/{a}/tokens/verify`, then `GET /user/tokens/verify` | `status` |
| Login domain | `GET /accounts/{a}/access/organizations` | `auth_domain` |
| Apps | `GET /accounts/{a}/access/apps` and `GET /zones/{z}/access/apps`, with `page` and `per_page=100` | `id`, `name`, `type`, `domain`, `destinations[].{type,uri,overrides[].behavior}`, `options_preflight_bypass`, `allowed_idps` |
| Policies | `GET /{accounts/{a} or zones/{z}}/access/apps/{id}/policies`, paged | `name`, `decision`, `include[]` as `email` or `everyone` or another kind |
| Providers | `GET /accounts/{a}/access/identity_providers`, paged | `id`, `name`, `type` |
| Backstop | `POST /accounts/{a}/access/apps` | `id` |

- **Rules.** An `include` rule is reduced to `Rule::Email(String)`, `Rule::Everyone` or `Rule::Other(kind)`. `exclude` and `require` are not read: they can only narrow access.
- **The backstop body.** `name` is `holo backstop *.<public_domain>`. The other fields are:
  - `type: self_hosted`;
  - `domain: *.<public_domain>`;
  - `destinations: [{type: public, uri: *.<public_domain>}]`;
  - `allowed_idps`: the chosen IDs;
  - `session_duration: 24h`;
  - `app_launcher_visible: false`;
  - `policies`: one inline policy, `{name: holo-owner, decision: allow, include: [{email: {email}}…]}`.

  An inline policy belongs to this app only, so no shared policy changes. The test host's backstop was made this way.
- **Unverified points.** The fakes in the tests follow these shapes. Two points could not be verified in the docs, and the live acceptance confirms them:
  - `result_info` on the policy list;
  - the token fallback statuses.

### 4. Classification

For each app that is not a `bookmark`, the destinations are its `public` entries of `destinations`, or else its `domain`. Each destination is a host pattern and a path. A path of `/` counts as no path. Each one is compared with the hostname `H` and the backstop pattern `W = *.<public_domain>`:

| Destination | Meaning |
|---|---|
| host `H`, no path | an exact app: the ownership rule, then the checks below |
| host `H` or `W`, with a path | a path app: stop |
| host `W`, no path | a backstop candidate |
| another pattern that matches `H` | another wildcard: stop |
| no match | ignored |

Every app that covers `H` must also pass three checks. It is `self_hosted`, none of its destinations has an override with the behavior `public`, and `options_preflight_bypass` is not `true`. Otherwise holo stops.

- **More than one backstop candidate** stops holo.
- **A backstop candidate** is accepted when `admits_only(its policies, emails)` holds. Its login methods are not checked: holo cannot fix that app, and the people admitted are the same either way.
- **The ownership rule** accepts an exact app only when it is named `DockFlare-H`, and `compose.local.yml` already set `dockflare.enable` to `true` before the run.
- **In the application check after the deployment**, the same scan runs. In addition, the exact app must exist and be the only one. Its `allowed_idps` must equal the chosen set, and `admits_only` must hold for its policies.

### 5. Flow

1. **Local checks**, with no request:
   - the arguments;
   - the stack (one stack);
   - the service, which must be enabled;
   - the unedited managed `dockflare` header;
   - `public_domain`;
   - the service's local `dockflare.*` labels: only the five are allowed;
   - the token.

   holo records whether the local file set `dockflare.enable` to `true`, and keeps the file's bytes, or the fact that it was missing.
2. **API checks**:
   1. the zone;
   2. the verification;
   3. the auth domain;
   4. the providers and the `--login` choice;
   5. the account's and the zone's apps;
   6. the policies of each covering app;
   7. the classification.
3. **`--check`**: holo logs the planned steps. If the route was on, it runs step 6 without `fail_closed`, and logs `verified` or fails with the manual stop command. Otherwise it logs `not verified`.
4. **Confirmation**: without a terminal and without `--yes`, holo fails here. Question 1 is asked only when the backstop is missing. Question 2 is always asked: write the labels and deploy.
5. **Changes**:
   1. create the backstop, then run step 2 again. This must find the new backstop, which must be valid;
   2. write the labels if they differ;
   3. `Deployment::up`.

   From the start of `up`, any error goes to `fail_closed`.
6. **Verification**: the login check, then the application check. Any failure or time-out goes to `fail_closed`.
7. **`fail_closed`**:
   1. `Deployment::stop(service)`;
   2. restore the saved `compose.local.yml` bytes, or remove the file if it did not exist;
   3. return an error that holds the cause and the result of each cleanup step.

   Restoring the bytes, rather than forcing `dockflare.enable=false`, keeps a route that was on by hand as it was. The UI then stays stopped until the user runs `holo docker up`, and the error says so.

The timings (5 seconds between polls, 3 minutes for the login check and 2 for the application check) live in one `Timing` value. Unit tests use zero durations, and the end-to-end tests use fakes that answer at once.

### 6. Prompts

`confirm(question, yes, input)` writes the question to stderr and reads one line from `input`. `access.rs` passes `stdin().lock()` when stdin is a terminal. A unit test passes a byte slice. There is no trait. Terminal detection uses `std::io::IsTerminal`, as `holo env set` does.

### 7. Labels and quoting

- **Values.** The values are built in code, and the JSON comes from `serde_json`. Email validation rejects `$`, quotes, whitespace and non-ASCII characters, so no value can trigger Compose interpolation, and `local_yaml::quote` writes it safely.
- **The skip.** Before writing, holo compares the five values with the file's current ones.
- **The template.** It is unchanged. Its comment still describes turning the route on by hand. That way stays supported, and the README presents `holo docker access` as the guided way.

### 8. Logging

- `info!`: each check result and each step.
- `debug!`: each request's purpose and status.
- `warn!`: a reused backstop, and each cleanup step of `fail_closed`.
- An email is logged only through `mask_email`.
- `Location` values, Cloudflare message texts and provider configs are never logged.

## Risks / Trade-offs

- **Dockflare's behavior** is the 3.1.6 behavior listed in Context. If a later version changes it, the application check fails, and holo stops the UI, which is safe. The README says to run `--check` again after a Dockflare image update.
- **A UI policy override in Dockflare** skips label reconciliation. The application check catches the mismatch, and holo stops the UI.
- **A hand-written stack `compose.yml`** that adds `dockflare.*` labels to the service is not read. The application check catches an app that differs, and the README lists this limit.
- **The zone-level app list** needs the token permission `Zone: Access: Apps and Policies: Read`. A token without it fails, and the error names the permission. This costs one more permission and closes a gap that the probe cannot see.
- **The backstop changes access for other subdomains.** The first question says so, and so does the README.
- **A failed re-run on a working route stops it.** This is fail-closed by design. The error says to run `holo docker up` after fixing the cause, or to rerun the command.
- **Emails in `compose.local.yml`.** The file stays on the host, and the spec and the README say so.

## Migration Plan

Nothing to migrate. Routes that were turned on by hand keep working. Running the command on one of them rewrites its five labels, after the second question. Rollback:

- `holo docker override <name> --unset-label …` for the labels;
- the Cloudflare dashboard for the backstop.
