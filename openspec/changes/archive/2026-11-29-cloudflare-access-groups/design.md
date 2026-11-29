# Design

## Context

See proposal.md for the motivation. This change builds on the archived change `cloudflare-access-setup` and on the current `cloudflare-access` spec. The facts below come from Dockflare 3.1.6's tagged source, and from a read-only look at a live state file, with emails and IDs masked.

- **Where groups live.** Dockflare keeps its access groups in memory, and saves them to `STATE_FILE_PATH` (default `/app/data/state.json`):
  - It writes a temporary file and then renames it, so a reader never sees a half-written file.
  - The file also holds the tunnel rules, agent keys, identity provider settings and a Cloudflare token.
  - Its top level holds `access_groups` (keyed by group ID) and `managed_rules` (keyed by `<hostname>|<path>`, so the route's root is `<hostname>|`).
- **What a group holds:** `id`, `display_name`, `policies` (a list of `{name, decision, include, exclude?, require?}`), `allowed_idps`, and an optional `cloudflare_policy_id`.
- **What a rule holds:** `access_policy_type`, `access_group_id` (a list), `access_app_id` and `access_policy_ui_override`.
- **The policy column.** Dockflare shows a group's `display_name` only for a rule whose `access_policy_type` is `group`.
- **What Dockflare applies for a group.** It reads the group from its state, normalizes it, and drops each `deny` policy that includes only everyone (the "effective" policies). Then:
  - **One effective policy, with `USE_REUSABLE_POLICIES` on** (the default): `sync_access_group_to_reusable_policy` compares the Cloudflare policy with the local group, and on any difference overwrites it with a PUT. The Cloudflare policy is the one at the group's `cloudflare_policy_id`, or else the one named `DockFlare-AccessGroup-<id>`. If neither exists, it creates the policy. The app then references that policy.
  - **Otherwise:** the effective policies go inline, plus `Default Deny` when any of them is `allow`.
  - **`allowed_idps`** is the group's login method IDs, or omitted when it has none.
  - **The app** keeps its name `DockFlare-<hostname>`. Dockflare updates the app recorded for the rule, or one found by domain.
  - **Then it records the outcome on the rule:** `access_app_id`, `access_policy_type: group` and `access_group_id`.
- **An overridden rule.** A rule with `access_policy_ui_override` skips the label policy entirely.
- **An unknown group** resolves no policies. Dockflare then deletes the rule's app and still publishes the route.
- **The live group** has one `allow` policy for one email, no login method, and `Default Deny`. Its `allowed_idps` is empty, and it has a `cloudflare_policy_id`. That policy can be shared with Dockflare on other hosts of the same account.

## Goals / Non-Goals

**Goals:**

- Prove what Dockflare will apply before the route exists, from the copy it applies: its local group, not Cloudflare's copy. A bypass group, or one that names someone else, never reaches the deployment.
- Prove after the deployment that Dockflare applied the group, so its UI shows it, and that the application is safe.
- Keep one exact-app rule for both label modes, so a route can move between them without deleting its application.

**Non-Goals:**

- **No guard for shared reusable policies.** On deployment Dockflare may overwrite the group's reusable Cloudflare policy with its local copy, and other routes may use that policy. This is Dockflare's own behaviour for every route that uses the group, so holo leaves it to Dockflare. The README says so. The user chose this scope after the second plan review.
- **No other Dockflare internals.** No writing of Dockflare's state, no Dockflare API calls, and no checks of the image or state schema version.
- **No other policy shapes.** No groups with rules other than `email` and `login_method`, or with policies other than `allow`, plus a `deny` that includes only everyone.

## Decisions

### 1. Read the group from Dockflare's state file

- **Why the state file.** Only Dockflare's local group decides what Dockflare applies. Cloudflare's copy can differ from it. Checking only after the deployment would leave a window of up to 2 minutes with a wrong group.
- **The path.** It is `<data_dir>/<service>/state.json`, the source of the template's `/app/data` bind mount. Before the deployment, the resolved-label check also checks the service's resolved configuration:
  - the bind mount with the target `/app/data` has that source;
  - the environment does not set `STATE_FILE_PATH`.

  So `--check` needs no resolve, which would regenerate files.
- **The parse.** holo parses the file as JSON, then takes only `access_groups.<id>` and `managed_rules["<hostname>|"]`, and drops the rest. Errors name keys and the path, never values. An unknown shape fails closed.
- **The version this relies on.** The template pins `alplat/dockflare:3.1.6`. AGENTS.md gains a rule: a change of the template's Dockflare image must recheck these fields.

### 2. Check the group

- **Which policies count.** As Dockflare does it, any `deny` policy that includes only `everyone` is dropped. The rest must:
  - all be `allow`;
  - include only `email` rules, which together are exactly the given emails;
  - have no `exclude`;
  - require at most one `login_method` rule. Cloudflare ANDs `require` rules, so two login methods would admit nobody.
- **The chosen login methods** are the union of the required login method IDs, each of which must be a provider of the account. With none, every provider is chosen.
- **Rules holo refuses.** `email_domain`, `ip`, `geo`, `service_token`, `everyone` in an `allow`, and any unknown key are refused. The error names the group and the rule kind, never an address.
- **Dockflare's own groups.** The IDs `public-default-bypass` and `authenticated-default` are refused before anything is read.

### 3. The route's rule in Dockflare's state

When the rule `<hostname>|` exists:

- **A UI override.** If it has `access_policy_ui_override` set, holo stops and says to revert the policy to the labels in Dockflare's UI, because Dockflare ignores the labels then.
- **A saved app ID.** Its `access_app_id`, if set, must be the exact app that holo accepted, or an ID that is not among the account's and the zone's applications. Otherwise Dockflare would update another application by that ID, which a failure after the deployment could not undo. holo already lists every application, and it keeps their IDs for this check.

### 4. The policy tests

- **`admits_exactly` changes:**
  - an `allow` policy may require one `login_method` rule for a chosen provider;
  - `deny` policies that include only everyone may be present, but only when every policy has a `precedence` and each deny comes after every allow.

  `exclude` stays refused. These changes never admit more people.
- **The read-back of a new backstop** keeps the strict form: no `require` and no `deny`.
- **`admits_only`**, the backstop test, is unchanged.

### 5. Login methods an application offers

- **The rule.** An application for the hostname offers only chosen login methods when its `allowed_idps` is a non-empty subset of the chosen set, or is empty while every provider is chosen. An empty list means every login method.
- **No locked-out policy.** Every login method that an `allow` policy requires must also be offered.
- **The backstop read-back stays exact.**

### 6. Wait for the applied group

In group mode, the application check also waits until the route's rule has:

- `access_policy_type: group`;
- `access_group_id` equal to `[<id>]`;
- `access_app_id` equal to the expected application's ID;
- no UI override.

On each poll, holo also re-reads the group's policies, after the same normalization. Only the policies are compared, not Dockflare's bookkeeping such as `cloudflare_policy_id`. Any change fails closed. An edit that Dockflare applied and that was then undone between two polls is outside the boundary: it is a new precondition that nobody edits the group during a run.

### 7. Labels

- **Group mode** writes the same five keys: `enable=true`, `access.groups=<id>`, and empty `access.policy`, `access.custom_rules` and `access.allowed_idps`.
- **The group ID** is restricted to `[a-z0-9-]+`, which is what Dockflare's UI allows.

### 8. Check only

- **When it verifies.** `--check --group` runs the verification only when the local labels already are the group labels with the route on.
- **Otherwise** it logs the label changes and `not verified`.

### 9. Modules

- **`holo-cloudflare/src/access.rs`:**
  - `Policy` gains `require: Vec<Rule>`, `excluded: bool` (in place of `narrowed`) and `precedence: Option<i64>`;
  - `Rule` gains `LoginMethod(String)`.
- **`holo-docker/src/dockflare_state.rs`** (new): it reads one group's policies and one rule from `state.json`.
- **`holo-docker/src/access_plan.rs`:**
  - `check_group_id`;
  - `check_group`;
  - `check_rule`;
  - the widened `admits_exactly`;
  - `offers`;
  - `route_labels` with a mode;
  - the resolved checks of the state path.
- **`holo-docker/src/access.rs`:**
  - the option;
  - the pre-checks;
  - the group wait.
- **`holo-docker/src/lib.rs`:** the clap option, which conflicts with `--login`.

### 10. Secrets

- **What holo keeps from the file.** It holds the parsed file only while it extracts the two entries, then drops it. It never logs or prints the file or any value from it.
- **Emails** become `Rule::Email`, whose `Debug` masks them.
- **The tests.** Synthetic fixtures plant a token, an agent key, an identity provider secret and an email, and the tests assert that none of them appears in errors or in the `-vv` output.

## Risks / Trade-offs

- **[Dockflare may overwrite a shared reusable policy with this host's copy of the group]** → Dockflare does this for every route that uses the group. The README says to keep a group the same on every host that shares an account.
- **[Dockflare's state format may change in a later version]** → The template pins 3.1.6, an unknown shape fails closed, and AGENTS.md requires a recheck.
- **[Someone edits the group in Dockflare's UI during a run]** → This is a new precondition. The wait re-reads the group, which catches an edit that stays.
- **[Cloudflare may keep the old `allowed_idps` when Dockflare's update omits it]** → The subset rule accepts the narrower list. The live acceptance shows which happens.

## Migration Plan

Nothing to migrate. Runs without `--group` behave as before. To move a route to a group, make the group in Dockflare's UI, then run `holo docker access <service> --email <you> --group <id>` after the release.
