# Tasks

## 1. Shared HTTPS crate

- [x] 1.1 Add `crates/holo-http`. Move these out of
  `crates/holo-update/src/github.rs`, with their unit tests:
  - `agent`, `native_roots`, `Origin`, `describe` and `LOOPBACK_HTTP`;
  - `check_transport`, which now names the service in its error;
  - `is_loopback` and the test-origin parser;
  - a redacted `Secret` type.

  `holo-update` uses the new crate, and its `Token` becomes `Secret`. Verify:
  `cargo test -p holo-http -p holo-update` passes, and so does
  `cargo test --test update`, with `crates/holo/tests/update.rs` unchanged.
  Commit: `refactor(http): share the HTTPS agent in holo-http`.

## 2. Cloudflare API client

- [x] 2.1 Add `crates/holo-cloudflare`. Its parts:
  - `client.rs`: the fixed API origin (`HOLO_CLOUDFLARE_API` in debug
    builds), an exact origin check before the token is added, the envelope,
    and complete paging. A 3xx and a 429 are errors, and an error carries
    only the status and the codes;
  - `token.rs`: the token and the permission list;
  - `zones.rs`: the zone walk from the hostname, and the token verification
    with the user fallback;
  - `access.rs`: the organization's `auth_domain`, the apps of an account or
    a zone, an app's policies, the providers, and creating the backstop.

  Verify with unit tests against a loopback fake:
  - the token goes only to the API origin, and never into `Debug`;
  - a redirect is an error;
  - an error has the codes but neither the message text nor the token;
  - paging reads two pages, accepts a short first page without
    `result_info`, and fails on a full one, on inconsistent counts, and at
    the page cap;
  - a request gives up after the timeout the caller set;
  - a destination of an unknown type, or a public one without a URI, is an
    error;
  - a child zone wins over its parent, and the walk reaches the parent;
  - an inactive zone is an error;
  - the verification falls back on 401;
  - destinations, overrides, `options_preflight_bypass` and policy rules
    are parsed;
  - a provider `config` that holds a secret is in no `Debug` output.

  Commit: `feat(cloudflare): add a Cloudflare API client crate`.
- [x] 2.2 Add `probe.rs`: a tokenless GET that follows no redirect and honors
  `HOLO_CLOUDFLARE_PROBE` in debug builds. It maps the answer as the "Login
  check" requirement says, against a given `auth_domain`. Verify with unit
  tests against a loopback fake:
  - a 302 to `https://team.cloudflareaccess.com/cdn-cgi/…` gives `Access`;
  - these give `Open`: a 302 to `other.cloudflareaccess.com`, to `/login`,
    to `http://team.cloudflareaccess.com/`, and to
    `https://evil.example.com/team.cloudflareaccess.com`, and a 200;
  - a 404, a 530 and a refused connection give `Retry`;
  - no `Location` value appears in a `Probe` or an error.

  Commit: `feat(cloudflare): probe a route for the Access login`.

## 3. Plan of the access setup

- [x] 3.1 Add `crates/holo-docker/src/access_plan.rs`, with these pure
  functions:
  - email validation and `mask_email`;
  - provider selection;
  - the local label check, and the resolved label check;
  - the classification of design.md section 4, with `domain` and the
    legacy `self_hosted_domains` counted, and the WARP rule;
  - `admits_exactly` and `admits_only`;
  - the backstop decision, and the read-back of a new backstop;
  - the exact-app rule, before and after the deployment;
  - the five label values.

  Verify with unit tests:
  - every row of the classification table, an app whose `domain` differs
    from its destinations, and a legacy app whose `self_hosted_domains`
    covers a path;
  - WARP: an app that allows it, and an app that does not set it under an
    organization that allows it;
  - a backstop that offers every login method, or one not chosen;
  - each stop rule: a path, a wildcard other than `*.<public_domain>`, an
    app that is not `self_hosted`, a `public` override,
    `options_preflight_bypass`, two backstop candidates, and two exact apps;
  - the exact-app rule: a match, and each mismatch (a second destination, a
    different `domain`, other providers, an extra email, a missing email);
    after the deployment, the recorded ID, or one new `DockFlare-<host>` app;
  - `admits_exactly` and `admits_only` with: `bypass`, `non_identity`, an
    unknown decision, `everyone`, a `group` rule, an empty include list,
    another email, only `deny` policies, none, and an `exclude` rule (fails
    `admits_exactly`, ignored by `admits_only`);
  - the read-back: a missing ID, other providers, a second destination;
  - `--login` that matches none or several;
  - a label JSON with two emails, byte for byte;
  - the resolved check: the template's labels with the five applied pass;
    an extra `dockflare.0.hostname` fails; another service naming the
    service, its container name or a network alias fails; port 5000
    published on `0.0.0.0` fails.

  Commit: `feat(docker): plan the Cloudflare Access setup`.

## 4. The command

- [x] 4.1 Add `holo docker access` in `lib.rs` and `access.rs`, with
  `--email`, `--login`, `--check` and `--yes`, and add it to
  `changes_one_stack`. Add these parts:
  - the local checks: an unedited managed file, no other local
    `dockflare.*` labels, and the saved bytes of the local file;
  - the API checks: the zone, which must not be the hostname itself, and
    the account's and the zone's apps;
  - the `--check` path, with its `verified` and `not verified` logs;
  - `confirm(question, yes, input)`, and a failure without a terminal when
    `--yes` is not given.

  Verify with end-to-end tests in a new `crates/holo/tests/access.rs`, with a
  stateful fake Cloudflare API and the fake `docker` script. Move the local
  HTTP server of `tests/update.rs` into `tests/common/` and use it from both
  files; `tests/update.rs` must still pass. Cover:
  - no token;
  - `--all`;
  - a service not made from the template, and an edited one;
  - a local `dockflare.0.hostname`;
  - an email with a `$`;
  - `--check` on a fresh account, with stdin not a terminal: the plan and
    `not verified` logged, no prompt, no `POST`, no file written, and exit 0;
  - `--check` on a matching exact app with a probe that redirects to the
    login: `verified`, and exit 0;
  - an exact app that admits another email;
  - a zone-level path app;
  - a zone for the hostname itself;
  - no terminal without `--yes`;
  - at `holo -vv docker access …`, no line holo writes that holds the email,
    the provider secret or the token.

  Commit: `feat(docker): add holo docker access checks`.
- [x] 4.2 Add the changes, the verification and `fail_closed`, in the order
  of design.md section 5:
  - question 1, the backstop, then its read-back;
  - question 2;
  - write the labels through a key and value entry in `overrides.rs` that
    shares `apply_flags`'s path;
  - the resolved check, with `Deployment::resolved_service`;
  - deploy with `Deployment::up`;
  - the login check and the application check with `Timing`, and
    `Client::set_deadline` for each;
  - `fail_closed`, with `Deployment::stop_service` and the restore that
    checks the written bytes.

  Verify with end-to-end tests:
  - a first run with `--yes`: one `POST` with the backstop body, the labels
    written exactly, the `docker` commands of `holo docker up`, and exit 0;
  - a second run: `compose.local.yml` keeps its bytes, no `POST`, and the
    stack deploys;
  - a reused backstop: no `POST`;
  - a read-back that misses the new ID: no file written, no `docker`
    command;
  - a backstop POST that Cloudflare commits but whose answer never comes:
    an error that the backstop may exist, and no file written;
  - a network alias route from another service: no `docker compose up`;
  - an extra `dockflare.0.hostname` in the stack's `compose.yml`: no
    `docker compose up`, and the file restored;
  - a probe that answers 200: `docker ps` with the Compose labels,
    `docker stop` with the ID, the file restored, and a failure that says
    the UI is stopped;
  - a failing `docker image prune`: a stop, a restore, and a failure;
  - a failing `docker stop`: an error that says the UI may still run;
  - a `compose.local.yml` changed by the fake `docker` during the run: not
    restored, and said so;
  - Dockflare's app with wrong providers: a stop, a restore, and a failure;
  - `--check` on a route that is on, with a probe that answers 200: no
    `docker` command, and an error that names `docker stop dockflare`.

  Unit tests with zero durations cover:
  - a login check and an application check that run out of time: both
    call `fail_closed`;
  - a conflict that appears before Dockflare's app: the application check
    fails at once;
  - a scripted `confirm` that declines the first question: nothing changed;
  - a scripted `confirm` that declines the second: the backstop is
    reported as created, and no file is written.

  Commit: `feat(docker): set up Cloudflare Access for the Dockflare UI`.

  As built, 4.1 and 4.2 landed in that one commit, and differ from the
  text above in three points:
  - `tests/access.rs` has its own fake Cloudflare API instead of sharing
    the server of `tests/update.rs`. The fake needs methods, query
    strings, `POST` bodies, changing state and the probe's answers, which
    the update server does not have; `tests/update.rs` is unchanged.
  - The resolved check uses `Deployment::resolved`, which returns the whole
    resolved configuration, because the check also reads other services.
  - The login check and the application check are `await_login` and
    `await_app`, which take the probe and the application list as
    closures, so unit tests run them with zero durations. No unit test
    shows that a timeout calls `fail_closed`: `deploy` sends every error
    after `up` to `fail_closed` through one arm, and the end-to-end tests
    of a probe that answers 200, a failing prune and Dockflare's wrong app
    go through that arm.

## 5. Next steps, docs and checks

- [x] 5.1 Change `dockflare_next_steps` in `lib.rs` to name
  `holo docker access <name> --email <you>`. Update its unit test and the
  end-to-end test of `holo docker new --template dockflare`.
  Commit: `feat(docker): suggest holo docker access after the template`.
  As built, `dockflare_next_steps` has no unit test; the end-to-end test
  covers it. The template's comment still names the manual
  `holo docker override` step, which stays valid, so the template keeps
  its version.
- [x] 5.2 Update README.md:
  - add a `holo docker access` section that covers:
    - the token and the permissions each command needs;
    - the flags, and what the command creates and writes, including the
      emails in `compose.local.yml`;
    - the backstop's effect on other subdomains;
    - that a failed run stops the UI and restores the file;
    - that the token is exported to `docker` and plugins, like other
      `holo env` variables;
    - the preconditions: a token that sees every zone and Access resource
      of the account, and nobody else editing Access during a run;
    - the limits: rerun `--check` after a Dockflare image update; an
      existing app for the hostname must already match, or be deleted;
  - in "Reaching the UI through the tunnel", put the command first and keep
    the manual steps as the alternative;
  - replace the "Single sign-on" paragraph based on Dockflare groups with
    `--login`;
  - add the command to the command table.

  Update AGENTS.md: add `holo-http`, `holo-cloudflare`, `access.rs` and
  `access_plan.rs` to the layout, and the rule that the Cloudflare token goes
  only to `https://api.cloudflare.com`, with `HOLO_CLOUDFLARE_API` and
  `HOLO_CLOUDFLARE_PROBE` read only in debug builds.

  Verify: `typos`, and a reread that confirms every flag and variable named
  exists. Commit: `docs(readme): document holo docker access`.
- [x] 5.3 Sol reviews the implementation. Fix every finding, with one commit
  per fix.
  As built: Sol found two blockers (the stop used the stack directory's
  project name instead of the resolved one; another route through an
  alias in other case escaped the check), five should-fixes (files changed
  during `up`, item counts of lists, emails in login method names, a
  `dockflare.enable` that `--check` cannot read, any 3xx passing the login
  check) and one README nit. Each has its own `fix` or `docs` commit.
- [x] 5.4 Sync the delta specs into `openspec/specs/` and archive the change.
  Run `openspec validate --all --strict`.
  Commit: `docs(openspec): archive the cloudflare-access-setup change`.
- [x] 5.5 Run `mise run ci`. Every step must pass.

## Workflow follow-up

- Open the PR into `main`. It references #35 without a closing keyword,
  because the live acceptance follows the release. The user merges it.
- Live acceptance on the test host, with a release binary, after the user's
  go-ahead. Run `--check` first. The test host's route was turned on by hand
  with a different rule name, so a full run rewrites the labels after the
  second question. Close #35 after the acceptance.
