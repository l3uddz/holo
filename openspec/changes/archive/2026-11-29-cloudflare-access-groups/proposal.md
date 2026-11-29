# Proposal

## Why

`holo docker access` writes the route's policy as Dockflare `custom` labels,
so Dockflare's list of managed rules shows the policy as "Custom". Users who
manage their other routes with Dockflare access groups see a group's name,
such as "Authenticated SSO", for every other route, and want the UI route to
show its group in the same way. Dockflare shows a policy's name only when the
route uses an access group. Dockflare keeps its groups in its own state file,
and only its web UI creates them. Dockflare has no API for groups.

This change is part of #35 and is delivered in the same pull request (#38)
as the `holo docker access` command.

## What Changes

- New option `holo docker access <service> --group <id>`, for an access
  group that the user made in Dockflare's UI. holo then:
  - **reads the group from Dockflare's own state**, before any change. That
    is the copy that Dockflare applies. The file is `state.json` in the
    service's data directory, which is the resolved bind mount of
    `/app/data`. holo reads only the group and the route's rule. It checks
    that the group allows exactly the given emails, optionally through
    login methods, and nothing else. Those login methods become the chosen
    ones, and a group with none offers every login method. It also checks
    that Dockflare's UI has not overridden the route's policy, and that
    Dockflare's saved application ID for the route cannot point at another
    application.
  - **writes the group label** in place of the custom policy:
    `dockflare.access.groups=<id>`, with `dockflare.enable=true` and empty
    `dockflare.access.policy`, `dockflare.access.custom_rules` and
    `dockflare.access.allowed_idps`.
  - **verifies as before**, and also waits until Dockflare's state shows
    the group applied to the route on the expected application. It fails
    closed if the group changed during the run.
- `--group` conflicts with `--login`, because the group sets the login
  methods. `--email` stays required: it names who must be the only people
  admitted, and holo checks the group against it.
- `--group` refuses Dockflare's own groups, `public-default-bypass` and
  `authenticated-default`, with a clear error.
- The checks of the application for the hostname accept the shape a group
  gives:
  - an `allow` policy may require a login method that was chosen and that
    the application offers;
  - a final `deny` policy may include everyone;
  - the application may offer fewer login methods than chosen, or every one
    when all are chosen.

  So a route can move from the custom labels to a group, and back, without
  deleting its application.
- `--check --group` on a route that does not use the group yet logs the
  label changes and `not verified`.
- Without `--group`, the command works as before.
- No preference, variable, template or generated file changes. Existing
  stacks deploy the same way, and the template keeps its version.

**Non-goals:**

- holo does not create, edit, sync or import Dockflare groups.
- No group with an IP, country, email-domain, service-token or other rule.
- No use of several groups on one route.
- No support for a `STATE_FILE_PATH` override, or for a data directory
  that is not a bind mount.
- No guard for the group's reusable Cloudflare policy. On deployment,
  Dockflare may overwrite it with this host's copy of the group, as it does
  for every route that uses the group. The README says so.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `cloudflare-access`:
  - the `--group` option and its labels;
  - reading the group and the route's rule from Dockflare's state;
  - the widened policy and login-method tests;
  - the wait for the applied group;
  - `--check` with a group.

## Impact

- `crates/holo-cloudflare/src/access.rs`: reads `require` and
  `login_method` rules, and a policy's precedence.
- `crates/holo-docker`:
  - a new module `dockflare_state.rs`, which reads one group and one rule
    from `state.json`;
  - `access_plan.rs`: the group and policy checks;
  - `access.rs` and `lib.rs`: the option and the flow.
- `crates/holo/tests/access.rs`: a fake `state.json` and tests for groups.
- README, AGENTS.md (a template image bump must recheck the state fields),
  the step 7 hint, and the `cloudflare-access` spec.
- The token needs no new permission.
