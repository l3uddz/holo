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

- [ ] 2.1 Add `crates/holo-cloudflare`. Its parts:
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
  - paging reads two pages, and fails on a page without `result_info`, on
    inconsistent counts, and at the page cap;
  - a child zone wins over its parent, and the walk reaches the parent;
  - an inactive zone is an error;
  - the verification falls back on 401;
  - destinations, overrides, `options_preflight_bypass` and policy rules
    are parsed;
  - a provider `config` that holds a secret is in no `Debug` output.

  Commit: `feat(cloudflare): add a Cloudflare API client crate`.
- [ ] 2.2 Add `probe.rs`: a tokenless GET that follows no redirect and honors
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

- [ ] 3.1 Add `crates/holo-docker/src/access_plan.rs`, with these pure
  functions:
  - email validation and `mask_email`;
  - provider selection;
  - the local label check;
  - the classification of design.md section 4, with the ownership rule;
  - `admits_only`;
  - the backstop decision;
  - the five label values;
  - the check of Dockflare's app.

  Verify with unit tests:
  - every row of the classification table;
  - each stop rule: a path, a wildcard other than `*.<public_domain>`, an
    app that is not `self_hosted`, a `public` override,
    `options_preflight_bypass`, two backstop candidates, and a foreign
    exact app;
  - the ownership rule, with and without `dockflare.enable` before the run;
  - `admits_only` with these policies: `bypass`, `non_identity`, an
    unknown decision, `everyone`, a `group` rule, another email, only `deny`
    policies, and none;
  - `--login` that matches none or several;
  - a label JSON with two emails, byte for byte;
  - the checks of Dockflare's app: wrong providers, an extra email, and two
    exact apps.

  Commit: `feat(docker): plan the Cloudflare Access setup`.

## 4. The command

- [ ] 4.1 Add `holo docker access` in `lib.rs` and `access.rs`, with
  `--email`, `--login`, `--check` and `--yes`, and add it to
  `changes_one_stack`. Add the local checks (an unedited managed file, no
  other local `dockflare.*` labels, and the saved bytes of the local file),
  the API checks, and the `--check` path with its `verified` and
  `not verified` logs. Add `confirm(question, yes, input)`, and fail without a
  terminal when `--yes` is not given.

  Verify with end-to-end tests in a new `crates/holo/tests/access.rs`, with a
  stateful fake Cloudflare API and the fake `docker` script. Move the local
  HTTP server of `tests/update.rs` into `tests/common/` and use it from both
  files; `tests/update.rs` still passes. Cover:
  - no token;
  - `--all`;
  - a service not made from the template, and an edited one;
  - a local `dockflare.0.hostname`;
  - an email with a `$`;
  - `--check` on a fresh account: the plan and `not verified` logged, no
    `POST`, no file written, and exit 0;
  - a foreign exact app;
  - a zone-level path app;
  - no terminal without `--yes`;
  - at `-vv`, no output line that holds the email, the provider secret or
    the token.

  Commit: `feat(docker): add holo docker access checks`.
- [ ] 4.2 Add the changes, the verification and `fail_closed`:
  - create the backstop, then run the API checks again;
  - write the labels through a key and value entry in `overrides.rs` that
    shares `apply_flags`'s path;
  - deploy with `Deployment::up`;
  - the login check and the application check with `Timing`;
  - `Deployment::stop`, and the restore of the saved bytes.

  Verify with end-to-end tests:
  - a first run with `--yes`: one `POST` with the backstop body, the labels
    written exactly, the `docker` commands of `holo docker up`, and exit 0;
  - a second run: `compose.local.yml` keeps its bytes, no `POST`, and the
    stack deploys;
  - a reused backstop: no `POST`;
  - a probe that answers 200: `docker compose … stop dockflare`, the file
    restored, and a failure;
  - a failing `docker image prune`: a stop, a restore, and a failure;
  - Dockflare's app with wrong providers: a stop, a restore, and a failure;
  - `--check` on a route that is on, with a probe that answers 200: no
    `docker` command, and an error that names `docker stop dockflare`.

  Unit tests with zero durations cover:
  - a login check and an application check that run out of time: both
    call `fail_closed`;
  - a scripted `confirm` that declines the first question: nothing written;
  - a scripted `confirm` that declines the second: the backstop is
    reported as created, and no file is written.

  Commit: `feat(docker): set up Cloudflare Access for the Dockflare UI`.

## 5. Next steps, docs and checks

- [ ] 5.1 Change `dockflare_next_steps` in `lib.rs` to name
  `holo docker access <name> --email <you>`. Update its unit test and the
  end-to-end test of `holo docker new --template dockflare`.
  Commit: `feat(docker): suggest holo docker access after the template`.
- [ ] 5.2 Update README.md:
  - add a `holo docker access` section that covers:
    - the token and the permissions each command needs;
    - the flags, and what the command creates and writes, including the
      emails in `compose.local.yml`;
    - the backstop's effect on other subdomains;
    - that a failed run stops the UI and restores the file;
    - that the token is exported to `docker` and plugins, like other
      `holo env` variables;
    - the limits: rerun `--check` after a Dockflare image update, and a
      stack `compose.yml` that adds `dockflare.*` labels is not read;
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
- [ ] 5.3 Sol reviews the implementation. Fix every finding, with one commit
  per fix.
- [ ] 5.4 Sync the delta specs into `openspec/specs/` and archive the change.
  Run `openspec validate --all --strict`.
  Commit: `docs(openspec): archive the cloudflare-access-setup change`.
- [ ] 5.5 Run `mise run ci`. Every step must pass.

## Workflow follow-up

- Open the PR into `main`. It references #35 without a closing keyword,
  because the live acceptance follows the release. The user merges it.
- Live acceptance on the test host, with a release binary, after the user's
  go-ahead. Run `--check` first. The test host's route was turned on by hand
  with a different rule name, so a full run rewrites the labels after the
  second question. Close #35 after the acceptance.
