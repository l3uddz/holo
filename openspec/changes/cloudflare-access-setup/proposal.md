# Proposal

## Why

Turning on the Dockflare UI route (#29) safely takes several manual steps in
the Cloudflare dashboard and in Dockflare's UI. Most hosts are headless, so most
users want this route, and the steps are easy to get wrong. If the Access
application is missing, Dockflare's admin UI is on the internet behind only its
password. The live check of #29 also showed that the Dockflare group
`authenticated-default` forces the one-time PIN. It showed that a group that
Dockflare does not know publishes the route without an Access application.

This change delivers #35. It also adds the small Cloudflare API layer and the
shared HTTPS client that #6 (direct routes with DNS records) will use.

## What Changes

- New command `holo docker access <service>`, for a service made from the
  Dockflare template. It sets up Cloudflare Access for the UI route through the
  Cloudflare API, and asks before each change:
  - **Read-only checks first.** It verifies the token, finds the zone of
    `public_domain` and its account, and lists the Access applications that
    cover `<service>.<public_domain>`, one of its paths, or the wildcard
    `*.<public_domain>`. It also lists the account's login methods. It stops
    on anything it cannot prove safe.
  - **Changes, each one shown and confirmed:**
    - create a wildcard backstop application for `*.<public_domain>` that
      admits only the given emails, unless a suitable one exists;
    - write the route's labels to the service's `compose.local.yml`;
    - deploy the stack as `holo docker up` does.
  - **Verification.** A request without a login must be redirected to the
    Cloudflare Access login, and the application that Dockflare creates must
    admit only the given emails and login methods. If the UI answers instead,
    or the application is wrong, holo runs `docker stop <service>`.
  - Options:
    - `--email <address>`, repeatable and required: who may log in;
    - `--login <name>`, repeatable: which login methods to offer, by name or
      type, such as `google`. Without it, every login method of the account
      is offered;
    - `--check`: run only the read-only checks, plus the verification when the
      route is already on. It changes nothing;
    - `--yes`: confirm every change without a prompt.
- The route's labels become `dockflare.enable=true`, an empty
  `dockflare.access.groups`, `dockflare.access.policy=custom`, a
  `dockflare.access.custom_rules` rule that allows the given emails, and
  `dockflare.access.allowed_idps` with the chosen login methods. This replaces
  the template's `authenticated-default` group for this route, so the user
  chooses the login methods. No Dockflare group is needed.
- New variable `CLOUDFLARE_API_TOKEN`, read from holo's environment and then
  from `holo env`. holo sends it only to `https://api.cloudflare.com` and never
  logs or prints it. Each command that uses the API names the permissions it
  needs.
- The next steps after `holo docker new ... --template dockflare` name
  `holo docker access <name> --email <you>` instead of the `override` command
  that turns the route on.
- `holo docker access` rejects `--all`, like the other commands that change one
  stack.
- README: a section for the command and its token permissions. It replaces the
  manual steps and the single sign-on advice based on Dockflare groups.
  AGENTS.md: the new crates and modules.

No preference (`holo config` key) changes. No generated file changes, except
the labels written to the user's `compose.local.yml` when the user confirms.
The template file stays at version 3, so `holo update` rewrites nothing.

Existing stacks deploy the same way. The command changes only a service that
it is run on, and only after confirmation. A route turned on by hand keeps
working, so no migration note is needed.

## Non-goals

- No DNS records. They belong to #6, which reuses the client.
- No command to turn the route off. The README keeps the procedure for turning
  it off and for stopping it at once.
- holo never edits or deletes an existing Access application, policy or group,
  which other hosts on the same account may share. It never creates or syncs
  Dockflare groups.
- holo never reads Dockflare's encrypted configuration or the token typed into
  Dockflare's setup wizard.
- `--check` proves only what the token can read. It cannot prove that the
  token may create applications.
- Access applications defined on the zone instead of the account are not
  listed. The verification request catches one that opens the UI.
- Hostnames other than `<service>.<public_domain>`, such as an override of
  `dockflare.hostname`.

## Capabilities

### New Capabilities

- `cloudflare-access`: the guided Cloudflare Access setup for a Dockflare UI
  route: the Cloudflare API token and its use, the read-only checks, the
  confirmed changes, and the verification.

### Modified Capabilities

- `stack-selection`: `access` joins the commands that change one stack and
  reject `--all`.
- `service-management`: the next steps after a Dockflare template name
  `holo docker access`.

## Impact

- New crate `holo-http`. It holds the HTTPS agent with the system's CA
  certificates, the transport check and the error descriptions, moved from
  `holo-update`. `holo-update` behaves as before.
- New crate `holo-cloudflare`: the Cloudflare API client and the access probe.
- `holo-docker`: the new `access` subcommand, which reuses the override and
  deploy code.
- No new external dependency. It uses the existing `ureq`, `rustls` and
  `serde_json`.
