# Tasks

## 1. Cloudflare client (commit `feat(docker): accept the policies a Dockflare group makes`)

- [x] 1.1 In `crates/holo-cloudflare/src/access.rs`:
  - give `Policy` a `require: Vec<Rule>`, an `excluded: bool` in place of `narrowed`, and a `precedence: Option<i64>`;
  - add `Rule::LoginMethod(String)`, read from `{"login_method":{"id":…}}`, whose `Debug` shows the ID.

  Verify with `reads_policies_without_showing_emails`, extended to the new fields.

## 2. Policy and login-method tests (in the same commit as group 1, because the client's `Policy` change breaks `access_plan.rs` until both land)

- [x] 2.1 Widen `admits_exactly` in `crates/holo-docker/src/access_plan.rs` as design §4 describes, with the chosen providers as a parameter. Keep the strict form for the read-back of a new backstop. Verify with unit tests:
  - a group shape passes: a required chosen login method and a final deny-everyone;
  - a login method that was not chosen fails;
  - `exclude` fails;
  - a deny with another rule fails;
  - a deny before an allow, or a deny without precedence, fails;
  - an allow that requires two login methods fails;
  - deny-only policies fail;
  - the backstop read-back refuses `require`.
- [x] 2.2 Replace `same_providers` for the application for the hostname with the rules of design §5: subset, empty means every provider, and each required login method is offered. Verify with unit tests:
  - an empty list passes when every provider is chosen;
  - an empty list fails when only some are chosen;
  - a subset passes;
  - a superset fails;
  - a required method that is not offered fails.

## 3. Dockflare state (in the same commit as group 4, because the reader has no caller until the option lands)

- [x] 3.1 Add `crates/holo-docker/src/dockflare_state.rs`, which reads `<data_dir>/<service>/state.json`. It returns the group's policies, and for the rule `<hostname>|`, if any, its `access_policy_type`, `access_group_id`, `access_app_id` and `access_policy_ui_override`. A missing file, a missing group or a mistyped key gives an error that names the key, never a value. Verify with unit tests on synthetic files: the live shape, a missing group, a missing rule, and wrong types. Also test a file that holds a token, an agent key and an identity provider secret, whose values appear in no error and no `Debug`.
- [x] 3.2 In the resolved checks of group mode, require the service's `/app/data` bind source to be `<data_dir>/<service>`, and `STATE_FILE_PATH` to be unset. Verify with unit tests on resolved JSON.

## 4. Group option (commit `feat(docker): set up the Dockflare UI route with an access group`)

- [x] 4.1 Add `--group <id>` in `crates/holo-docker/src/lib.rs`. It conflicts with `--login`, and goes into `access::Options`. Add `check_group_id`, which accepts `[a-z0-9-]+` and refuses Dockflare's two system groups. Verify with unit tests, and with e2e tests showing that `--group x --login google` and `--group public-default-bypass` fail before any request.
- [x] 4.2 Add `check_group` and `check_rule` to `access_plan.rs`, as design §2 and §3 describe. Verify with unit tests:
  - `check_group`: bypass, another email, `email_domain`, `exclude`, an unknown provider, two login methods in one policy, none, and one login method per policy;
  - `check_rule`: no rule, a UI override, the accepted app ID, an unknown app ID, and another app's ID.
- [x] 4.3 Give `route_labels` a mode: custom with providers, or group with an ID. Verify with `builds_the_route_labels` and `checks_the_resolved_labels` in both modes.
- [x] 4.4 In `crates/holo-docker/src/access.rs`:
  - with `--group`, read the state and run the group and rule checks with the read-only checks, before the backstop decision. Keep every listed application ID for `check_rule`;
  - log the group and the chosen login methods, with masked names, in the plan;
  - in the application check, also wait for the applied group of design §6, and fail closed when the group's policies changed;
  - in `--check`, follow design §8.

  Verify with unit tests of the wait seam.
- [x] 4.5 Extend `crates/holo/tests/access.rs`. The fake writes `state.json` into the data directory, and on `up -d` it marks the group as applied. The fake Cloudflare server serves a Dockflare app whose policies come from the group. Add e2e tests:
  - a first run with a group writes the group labels, waits for the applied group, and verifies;
  - a missing state file fails before any change;
  - an unknown group fails before any change;
  - a bypass group fails before any change;
  - a group with another email fails without showing it;
  - an overridden route fails before any change;
  - a rule that names another application fails before any change;
  - an app from the custom labels verifies only once the state shows the group applied;
  - a group edited during the run fails and stops the UI;
  - `--check --group` on custom labels logs `not verified` and exits 0;
  - `--check --group` with the group applied verifies;
  - `-vv` output holds no email and no token from the state.

## 5. Docs and spec (commit `docs(docker): document holo docker access --group`)

- [x] 5.1 README "Reaching the UI through the tunnel":
  - `--group`;
  - how to make the group in Dockflare's UI: emails, and optional login methods;
  - that holo reads Dockflare's state read-only;
  - that Dockflare may overwrite the group's shared Cloudflare policy with this host's copy;
  - that a group edit reaches every route that uses it;
  - the new precondition: no group edits during a run;
  - the limits.

  Also update the command table row. Verify by reading it against the spec.
- [x] 5.2 AGENTS.md: add `dockflare_state.rs` to the layout, and a rule that a change of the template's Dockflare image must recheck the state fields. Update the step 7 hint in `lib.rs` and its text in `crates/holo/tests/cli.rs`. Verify with `cargo test -p holo --test cli`.
- [x] 5.3 Run `mise run ci` and `openspec validate --all --strict`.

## Workflow follow-up

- Sol reviews the implementation, and each finding gets fixed in its own commit. Sol's review of `3ac9c34..eb48d02` found:
  - two blockers. A second mount at or below `/app/data` could shadow `state.json`, and Dockflare's older rule key `<hostname>` (without `|`) was not read. Fixed in `1a54adc` and `91d2e46`.
  - two should-fixes. Malformed group policies, such as a `require` object, passed as no requirement, and errors could name a value from the file; both are fixed in `91d2e46`. The README overstated when a route can move to a group directly; fixed in `d7a6727`.
  - one nit: the end-to-end tests marked the group as applied during the deployment, so no test waited for it. Fixed in `4c6fa24`.

  Sol has not re-checked these fixes.
- Sync the delta into `openspec/specs/cloudflare-access/spec.md`, and archive the change in PR #38.
- Rewrite PR #38's title and description to cover groups.
- Live acceptance on the test server after the merge and a release, with the user's go-ahead:
  - Dockflare shows the group's name;
  - the app keeps its ID;
  - which `allowed_idps` the app has after Dockflare's update;
  - the policy list reports `precedence` for the group's policies.
