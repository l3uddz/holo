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
- Fail closed within the boundary below. A run either ends verified, or fails with an error that reports each change only as far as holo confirmed it:
  - **Backstop:** not created, created and read back, or unknown. The POST failed or timed out, so it may exist; the error says to check the dashboard.
  - **Labels:** not written, written and restored, or written and left. The file changed after holo wrote it.
  - **UI:** not started, stopped and confirmed, or possibly running. The error names `docker stop <service>`.

**Boundary.** v1 defends against three things:

- the user's own mistakes:
  - wrong labels;
  - a hand-made app that admits too much or bypasses Access;
  - an edited template;
  - extra routes in the Compose files;
- the Dockflare 3.1.6 behaviors listed in Context;
- races between the deployment and Access.

It assumes three preconditions, which the README and the missing-token error state:

- the token sees every zone and every Access resource of the account, so no scoped token hides an app;
- nobody else edits Access on the account during a run;
- nobody edits the stack's Compose files during a run. holo resolves the configuration again after `up` and fails closed when it changed, which catches an edit that stays, but not one undone before that check.

Cloudflare can prove enforcement only once the route exists. So holo first reads the configuration back, then probes straight after the deployment, and stops on a failure. Anything outside this boundary is a limit listed under Risks, not a blocker.

**Non-Goals:**

- No retries or backoff for rate limits. A 429 is an error.
- No prompt to pick emails or login methods. The flags carry them, so the command can be scripted.
- No adoption or narrowing of an existing app for the hostname: holo accepts one only when it already matches.
- No revocation of Access sessions.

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
  - `probe.rs`: `Prober::new(hostname)` and `check(auth_domain, timeout) -> Probe`. A check returns `Access`, `Open(status)`, or `Retry(reason)`. It sends no token, follows no redirect, and never keeps or logs `Location`.
  - `Client::set_deadline` makes each later request end by a deadline, so a check keeps within its time budget.
- **`crates/holo-docker/src/access_plan.rs`** (new), pure functions:
  - `mask_email` and email validation;
  - provider selection;
  - classifying each app against the hostname;
  - `admits_exactly` and `admits_only`;
  - the backstop decision, and the read-back of a new backstop;
  - the exact-app rule;
  - the five label values;
  - the check of the local `dockflare.*` labels and of the resolved ones.
- **`crates/holo-docker/src/access.rs`** (new): the `holo docker access` subcommand. It runs the flow in section 5 as small fallible functions: `local_checks`, `api_checks`, `confirm`, `create_backstop`, `write_labels`, `check_resolved`, `deploy`, `verify`, `fail_closed`. Each one stays below the complexity limit. It sets the client's request timeout for each phase.
- **`overrides.rs`** gains a `pub(crate)` entry that applies label edits given as key and value pairs, through the same path as `apply_flags`. That path writes, checks, and rolls back. It also reads the service's current local labels, which `access.rs` needs for the comparison.
- **`deploy.rs`** gains two methods:
  - `Deployment::resolved_service()` generates the files and returns, from `docker compose config --format json` held in memory only, each service's `dockflare.*` labels, the service's `container_name`, network aliases and published ports;
  - `Deployment::stop_service(service)` finds the containers by their Compose labels with `docker ps`, stops them by ID, and confirms that they stopped. It reads no Compose file.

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
| Organization | `GET /accounts/{a}/access/organizations` | `auth_domain`, `allow_authenticate_via_warp` |
| Apps | `GET /accounts/{a}/access/apps` and `GET /zones/{z}/access/apps`, with `page` and `per_page=100` | `id`, `name`, `type`, `domain`, `destinations[].{type,uri,overrides[].behavior}`, `self_hosted_domains`, `options_preflight_bypass`, `allow_authenticate_via_warp`, `allowed_idps` |
| Policies | `GET /{accounts/{a} or zones/{z}}/access/apps/{id}/policies`, paged | `name`, `decision`, `include[]` as `email` or `everyone` or another kind, and whether `exclude` or `require` is non-empty |
| Providers | `GET /accounts/{a}/access/identity_providers`, paged | `id`, `name`, `type` |
| Backstop | `POST /accounts/{a}/access/apps` | `id` |

- **Rules.** An `include` rule is reduced to `Rule::Email(String)`, `Rule::Everyone` or `Rule::Other(kind)`. For `exclude` and `require`, holo reads only whether they are empty, as `Policy::narrowed`: `admits_exactly` needs them empty, and `admits_only` ignores them, because they only narrow.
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

For each app that is not a `bookmark`, the destinations are its `public` entries of `destinations`, plus its `domain` when that is set, plus its `self_hosted_domains` when it has no `destinations`. The `domain` counts even when `destinations` is set, because Dockflare finds an app by `domain`. An unknown destination type is an error. Each destination is a host pattern and a path, where a path of `/` counts as no path. Each one is compared with the hostname `H` and the backstop pattern `W = *.<public_domain>`:

| Destination | Meaning |
|---|---|
| host `H`, no path | an exact app |
| host `H` or `W`, with a path | a path app: stop |
| host `W`, no path | a backstop candidate |
| another pattern that matches `H` | another wildcard: stop |
| no match | ignored |

Every app that covers `H` must also pass three checks:

- it is `self_hosted`;
- none of its destinations has an override with the behavior `public`;
- `options_preflight_bypass` is not `true`;
- a WARP session is no login for it: its `allow_authenticate_via_warp` is `false`, or unset while the organization's is `false`.

Otherwise holo stops. Two or more backstop candidates, or two or more exact apps, also stop holo.

- **The policy tests:**
  - `admits_exactly(policies, emails)`: every policy is `allow`, with a non-empty include list of `email` rules only, and their addresses equal the given set.
  - `admits_only(policies, emails)`: at least one policy is `allow`, and every policy is `allow` or `deny`. Each `allow` policy has a non-empty include list of `email` rules for given addresses.

  Unknown decisions, rules and missing fields fail both tests.
- **A backstop candidate** is accepted when `admits_only` holds and its `allowed_idps` is a non-empty subset of the chosen set. The edge may serve the backstop for the hostname until Dockflare's app takes over, so the backstop must offer no other login method.
- **An exact app before the run** is accepted only when it already is what the run will make:
  - one destination, which is `H`, and a `domain` equal to `H`;
  - no override, and no preflight bypass;
  - `allowed_idps` equal to the chosen set;
  - `admits_exactly` for its policies.

  holo records its ID. Any other exact app stops holo, with advice to delete it. This rule ignores the app's name and whether the route was on, so a first run and a rerun follow the same logic.
- **The read-back of a new backstop** requires the app with the returned ID to be the only candidate. That app has only `W` as destination and domain, has `allowed_idps` equal to the chosen set, and passes `admits_exactly`.
- **In the application check after the deployment**, every stop rule applies on each poll. The expected app is the recorded one, by ID, or else the one new exact app named `DockFlare-H`. It must pass the exact-app rule. holo waits only while it is missing.

### 5. Flow

1. **Local checks**, with no request:
   - the arguments;
   - the stack (one stack);
   - the service, which must be enabled;
   - the unedited managed `dockflare` header;
   - `public_domain`;
   - the service's local `dockflare.*` labels: only the five are allowed;
   - the token.

   holo keeps the local file's bytes, or notes that it was missing.
2. **API checks**, each request limited to 30 seconds:
   1. the zone, which must be `public_domain` or a parent of it;
   2. the verification;
   3. the auth domain;
   4. the providers and the `--login` choice;
   5. the account's and the zone's apps;
   6. the policies of each covering app;
   7. the classification.
3. **`--check`**: holo logs the planned steps. If the local file had `dockflare.enable: "true"`, holo runs step 7 without `fail_closed`, then logs `verified` or fails with the manual stop command. Otherwise it logs `not verified`. It asks nothing.
4. **No terminal**: without one and without `--yes`, holo fails here, having changed nothing.
5. **The backstop**, only when it is missing:
   1. question 1;
   2. `create_backstop`;
   3. step 2 again, with the read-back rule.

   A decline changes nothing. A failure after the creation reports that the backstop exists.
6. **The labels and the deployment**:
   1. question 2. A decline reports what step 5 created;
   2. write the labels if they differ, and keep the written bytes;
   3. the resolved check, with `Deployment::resolved_service`. The service's `dockflare.*` labels must be the template's with the five applied, and its published ports must bind 5000 only to `127.0.0.1`. No other service's `dockflare.*` label may name the service, its `container_name`, or any of its network `aliases`. On a failure, holo restores the file and fails, having started nothing;
   4. `Deployment::up`. From its start, any error goes to `fail_closed`.
7. **Verification**: the login check, then the application check, each with its own deadline. `Client::set_deadline` makes every request, including each page of a list, end by it, and each request takes at most 30 seconds. Any failure or time-out goes to `fail_closed`.
8. **`fail_closed`** always runs all three steps, independently:
   1. **Find**: `docker ps -q` with the filters `label=com.docker.compose.project=<project>` and `label=com.docker.compose.service=<service>`. This needs no Compose file, so it works when the Compose model is broken.
   2. **Stop**: `docker stop <id>…`, then the same `docker ps` with `status=running`. An empty result confirms the stop.
   3. **Restore**: only if the file's current bytes equal the bytes this run wrote, holo puts back the saved bytes, or removes the file if it did not exist. Otherwise it leaves the file and says so.

   The error lists the cause and the result of each step. It says the UI is stopped only when the stop was confirmed; otherwise it says the UI may still be running, and names `docker stop <service>`.

   Restoring the bytes, rather than forcing `dockflare.enable=false`, leaves a route that was turned on by hand as it was. The UI then stays stopped until the user runs `holo docker up`, and the error says so.

The timings live in one `Timing` value: 5 seconds between polls, 3 minutes for the login check, 2 minutes for the application check, and 30 seconds per request. Unit tests use zero durations. The end-to-end tests use fakes that answer at once.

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

- **Outside the boundary.** holo does not detect a scoped token that hides apps or a child zone, or another person editing Access during the run. The README and the missing-token error state the preconditions.
- **Dockflare's behavior** is the 3.1.6 behavior listed in Context. If a later version changes it, the application check fails, and holo stops the UI, which is safe. The README says to run `--check` again after a Dockflare image update.
- **A policy override in Dockflare's UI** skips label reconciliation. The application check catches the mismatch, and holo stops the UI.
- **The probe proves enforcement only after the route exists.** Between `up` and the first probe, Access protects the route through the backstop or the matched exact app. holo reads both back before `up`.
- **Existing sessions.** Narrowing access does not end sessions already granted. holo never narrows an existing app, so no session outlives a policy that holo wrote.
- **The zone-level app list** needs the token permission `Zone: Access: Apps and Policies: Read`. A token without it fails, and the error names the permission.
- **The backstop changes access for other subdomains.** The first question says so, and so does the README.
- **A failed re-run on a working route stops it.** This is fail-closed by design. The error says to run `holo docker up` after fixing the cause, or to rerun the command.
- **Emails in `compose.local.yml`.** The file stays on the host, and the spec and the README say so.

## Migration Plan

Nothing to migrate. Routes that were turned on by hand keep working. Running the command on one of them rewrites its five labels, after the second question. Rollback:

- `holo docker override <name> --unset-label …` for the labels;
- the Cloudflare dashboard for the backstop.
