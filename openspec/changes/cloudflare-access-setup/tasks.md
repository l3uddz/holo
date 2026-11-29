# Tasks

## 1. Shared HTTPS crate

- [ ] 1.1 Add `crates/holo-http`. Move `agent`, `native_roots`,
  `check_transport` (now naming the service in its error), `is_loopback`, the
  test-origin parser, `describe`, `LOOPBACK_HTTP` and a redacted `Secret`
  type out of `crates/holo-update/src/github.rs`, with their unit tests.
  `holo-update` uses the new crate, and its `Token` becomes `Secret`. Verify:
  `cargo test -p holo-http -p holo-update` passes, and so does
  `cargo test --test update`, with `crates/holo/tests/update.rs` unchanged.
  Commit: `refactor(http): share the HTTPS agent in holo-http`.

## 2. Cloudflare API client

- [ ] 2.1 Add `crates/holo-cloudflare`, with these modules:
  - `client.rs`: the API origin (`HOLO_CLOUDFLARE_API` in debug builds),
    the bearer token, the envelope, paging, and a 3xx answer as an error;
  - `token.rs`: `CLOUDFLARE_API_TOKEN` from the environment, then from
    `holo env`, and the permission list;
  - `zones.rs`: the zone walk and the token verification with its user
    fallback;
  - `access.rs`: list the apps and the providers, and create an app.

  Unit tests use a loopback fake. They cover:
  - the token sent only to the API origin, and never in `Debug`;
  - a redirect as an error;
  - an error summary that has the codes and messages but not the token;
  - paging over two pages;
  - a zone found at the parent domain;
  - an inactive zone;
  - the verification fallback on 401;
  - parsing only the listed fields, with a provider `config` that holds a
    secret, which no `Debug` output contains.

  Verify: `cargo test -p holo-cloudflare`.
  Commit: `feat(cloudflare): add a Cloudflare API client crate`.
- [ ] 2.2 Add `probe.rs`: a tokenless GET that follows no redirect, honors
  `HOLO_CLOUDFLARE_PROBE` in debug builds, and maps an answer to `Access`,
  `Open` or `Retry` as the "Login check" requirement says. Verify with unit
  tests against a loopback fake for these answers:
  - a 302 to `x.cloudflareaccess.com`: `Access`;
  - a 302 to `/login`: `Open`;
  - a 200: `Open`;
  - a 404, a 530, and a refused connection: `Retry`;
  - a 302 to `evil.example.com/cloudflareaccess.com`: `Open`.

  Commit: `feat(cloudflare): probe a route for the Access login`.

## 3. Plan of the access setup

- [ ] 3.1 Add `crates/holo-docker/src/access_plan.rs` with pure functions:
  - email validation and `mask_email`;
  - provider selection by name or type;
  - classification of the apps against the hostname and
    `*.<public_domain>`;
  - the backstop decision;
  - the five label values;
  - the check of Dockflare's app.

  Verify with unit tests for each row of the classification table in
  design.md, for each backstop rule (`bypass`, `non_identity`, `everyone`, no
  policies, two candidates), and for `--login` that matches none or several.
  Test that a label JSON with two emails is byte-exact. Test the checks of
  Dockflare's app: wrong providers, an extra email, a `bypass` policy, and
  two exact apps. Commit: `feat(docker): plan the Cloudflare Access setup`.

## 4. The command

- [ ] 4.1 Add `holo docker access` in `lib.rs` and `access.rs`, with the
  options `--email`, `--login`, `--check` and `--yes`. It is added to
  `changes_one_stack`. It runs the local checks, then the API checks, and
  logs the plan. `--check` stops there. Add the `Confirm` trait with the
  `Terminal` and `Yes` implementations, and fail without a terminal when
  `--yes` is not given. Verify with end-to-end tests in a new
  `crates/holo/tests/access.rs`, which uses a stateful fake Cloudflare API
  and the fake `docker` script. Move the local HTTP server of
  `tests/update.rs` into `tests/common/` to share it. The tests cover:
  - no token;
  - `--all`;
  - a service that is not from the template;
  - an overridden hostname;
  - an email with a `$`;
  - `--check` on a fresh account, with the plan logged, no `POST`, no file
    written and exit 0;
  - a foreign exact app, which fails and names it;
  - no terminal without `--yes`;
  - no output line at `-vv` containing the email or the provider secret.

  Commit: `feat(docker): add holo docker access checks`.
- [ ] 4.2 Add the changes and the verification:
  - create the backstop;
  - write the labels through a new key and value entry in `overrides.rs`
    that reuses `apply_flags`;
  - deploy with `Deployment::up`;
  - run the login check, then the app check, with a `Timing` struct;
  - on a failed check, stop with the new `Deployment::stop`.

  Verify with end-to-end tests:
  - a first run with `--yes`: one `POST` with the backstop body, the labels
    written exactly, the `docker compose ... up` commands of
    `holo docker up`, and exit 0;
  - a second run, which leaves `compose.local.yml` unchanged and sends no
    `POST`;
  - a reused backstop, with no `POST`;
  - a probe answering 200: `docker stop dockflare` and a failure;
  - Dockflare's app with wrong providers: `docker stop` and a failure;
  - `--check` on a route that is on with a probe answering 200: no
    `docker` command, an error naming `docker stop dockflare`.

  Unit tests cover the timeouts with zero durations: the login check that
  runs out of time runs no stop, and so does the app check. A unit test with
  a scripted `Confirm` checks that a "no" at the backstop question writes
  nothing.
  Commit: `feat(docker): set up Cloudflare Access for the Dockflare UI`.

## 5. Next steps, docs and checks

- [ ] 5.1 Change `dockflare_next_steps` in `lib.rs` to name
  `holo docker access <name> --email <you>`, and update its unit test and
  the end-to-end test of `holo docker new --template dockflare`.
  Commit: `feat(docker): suggest holo docker access after the template`.
- [ ] 5.2 README:
  - add a `holo docker access` section, covering the token, its permissions
    for each command, the flags, what it creates and writes (emails in
    `compose.local.yml`), and the backstop's effect on other subdomains;
  - note that zone-level apps are not checked, to run `--check` again after
    a Dockflare image update, and that the token is exported to `docker` and
    plugins like other `holo env` variables;
  - rewrite "Reaching the UI through the tunnel" to use the command, keeping
    the manual steps as a short fallback;
  - replace the "Single sign-on" paragraph based on Dockflare groups with
    `--login`;
  - add the command to the command table.

  AGENTS.md: add `holo-http`, `holo-cloudflare`, `access.rs` and
  `access_plan.rs` to the layout, and the rule that the Cloudflare token goes
  only to `https://api.cloudflare.com`, with `HOLO_CLOUDFLARE_API` and
  `HOLO_CLOUDFLARE_PROBE` only in debug builds. Verify: `typos`, and a reread
  that every flag and variable named exists.
  Commit: `docs(readme): document holo docker access`.
- [ ] 5.3 Run `mise run ci`. Every step must pass.

## Workflow follow-up

- Sol reviews the implementation. Fix the findings.
- Sync the delta specs and archive the change in the same PR.
- Open the PR into `main` with `Closes #35`. The user merges it.
- Live acceptance on the test host with a release binary, after the user's
  go-ahead. Run `--check` first. The test host's route was turned on by hand
  with a different rule name, so a full run rewrites the labels after a
  confirmation.
