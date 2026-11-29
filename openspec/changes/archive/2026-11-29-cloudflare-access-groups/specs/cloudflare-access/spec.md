# Spec Delta

## MODIFIED Requirements

### Requirement: Access setup command

`holo docker access <service>` SHALL act on one service of one stack, chosen by the stack options. Its options SHALL be:

- `--email <address>`: repeatable and required;
- `--login <name>`: repeatable;
- `--group <id>`;
- `--check`;
- `--yes`.

It SHALL run the read-only checks, then the confirmed changes, then the verification, and stop at the first failure. holo's lines SHALL go to stderr, and `docker` output passes through. It SHALL exit 0 only when every step it ran passes.

#### Scenario: First run on a new host

- **GIVEN** `core/dockflare` was made from the Dockflare template, `public_domain` is `example.com`, `CLOUDFLARE_API_TOKEN` is stored, and no Access application covers `example.com`'s subdomains
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo creates the backstop application for `*.example.com`, writes the route's labels, and deploys the stack
- **AND** it exits 0 once `https://dockflare.example.com/` redirects to the account's Access login, and Dockflare's new application for `dockflare.example.com` admits exactly `me@example.com`

#### Scenario: No email

- **WHEN** the user runs `holo docker access dockflare`
- **THEN** holo fails with an error that `--email` is required, and sends no request

#### Scenario: Group and login method

- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --login google`
- **THEN** holo fails with an error that `--group` cannot be used with `--login`, and sends no request

### Requirement: Login methods

holo SHALL list the account's identity providers, and read only their ID, name and type. Each `--login` SHALL match one provider by name or by type, ignoring case. A name that matches none or several SHALL be an error that lists the names. Without `--login` or `--group`, holo SHALL use every provider. With `--group`, the group's policy sets them. With no provider, holo SHALL fail and say to add a login method in Cloudflare Zero Trust.

#### Scenario: Google only

- **GIVEN** the account has the providers `Google` of type `google` and `One-time PIN` of type `onetimepin`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --login google`
- **THEN** holo offers only the Google provider on the route and on a new backstop application

### Requirement: Policies of a covering application

holo SHALL read the policies of each covering application from that application's policy list, with each policy's decision, its precedence when given, and its `include`, `exclude` and `require` rules. Every rule SHALL be read as an `email` rule with one address, an `everyone` rule, a `login_method` rule with one provider ID, or a rule of another kind.

#### Scenario: Reusable policy

- **GIVEN** the application for `*.example.com` uses a reusable policy that includes `everyone`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo reads that policy from the application's policy list, and stops at it

### Requirement: Existing application for the hostname

An application that covers the hostname exactly SHALL be accepted only when it already is what the run would make. It is `self_hosted`, its one destination and its `domain` are the hostname, it has no override and no `options_preflight_bypass`, it offers only chosen login methods, and its policies admit exactly the given emails. Otherwise holo SHALL stop, change nothing, name the application, and say to delete it first.

#### Scenario: Route turned on before

- **GIVEN** `DockFlare-dockflare.example.com` covers only `dockflare.example.com`, offers only the chosen provider, and has one `allow` policy that includes only `me@example.com`, and the route redirects to the account's login
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo accepts that application, logs `verified`, and exits 0

#### Scenario: Application that admits more people

- **GIVEN** an application for `dockflare.example.com` has a policy that includes `me@example.com` and `you@example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names the application and says to delete it, and changes nothing

#### Scenario: Application from the custom labels, run with a group

- **GIVEN** an earlier run without `--group` made `DockFlare-dockflare.example.com`, which offers every provider and allows only `me@example.com`
- **AND** the group `sso` allows only `me@example.com` and requires no login method
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --check`
- **THEN** holo accepts that application, logs the label changes it would make and `not verified`, and exits 0

### Requirement: Policies that admit exactly the given emails

A set of policies SHALL admit exactly the given emails when it has an `allow` policy, and:

- each `allow` policy includes only `email` rules, has no `exclude`, and requires at most one login method, which is chosen;
- each other policy is a `deny` that includes only `everyone`, and every policy has a precedence, with each `deny` after every `allow`;
- the addresses of the `allow` policies are exactly the given emails.

Any other decision or rule SHALL fail this test.

#### Scenario: Excluded address

- **GIVEN** an `allow` policy includes `me@example.com` and excludes `me@example.com`
- **WHEN** holo checks that it admits exactly `me@example.com`
- **THEN** the test fails

#### Scenario: Policies from a Dockflare group

- **GIVEN** an `allow` policy includes `me@example.com` and requires the chosen provider `idp-1`, and a `deny` policy with a later precedence includes `everyone`
- **WHEN** holo checks that they admit exactly `me@example.com`
- **THEN** the test passes

#### Scenario: Login method that was not chosen

- **GIVEN** an `allow` policy includes `me@example.com` and requires the provider `idp-2`, which was not chosen
- **WHEN** holo checks that it admits exactly `me@example.com`
- **THEN** the test fails

### Requirement: Route labels

Without `--group`, after the second confirmation, holo SHALL set these labels in `compose.local.yml`, as `holo docker override` does:

- `dockflare.enable`: `true`;
- `dockflare.access.groups`: empty;
- `dockflare.access.policy`: `custom`;
- `dockflare.access.custom_rules`: a JSON list of one `allow` policy, `holo-owner`, that includes each email;
- `dockflare.access.allowed_idps`: the chosen providers' IDs, joined by commas.

The emails are thus stored in the file.

#### Scenario: Labels written

- **GIVEN** the chosen provider has the ID `idp-1`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** the `dockflare` service in `core/dockflare/compose.local.yml` has `dockflare.access.custom_rules` set to `[{"name":"holo-owner","decision":"allow","include":[{"email":{"email":"me@example.com"}}]}]`, and `dockflare.access.allowed_idps` set to `idp-1`

### Requirement: Application check

After the login check passes, holo SHALL list the applications every 5 seconds for up to 2 minutes, apply every stop rule on each list, and stop at once on a conflict. It SHALL wait only while the expected application is missing or, with `--group`, while Dockflare's state does not show the group applied to it. Expected is the application accepted before the run, by ID, else one new `DockFlare-<hostname>`. It SHALL pass the rule for an existing application.

#### Scenario: Group that Dockflare does not know

- **GIVEN** Dockflare published the route but created no application, so only the backstop covers `dockflare.example.com`
- **WHEN** holo checks the application for 2 minutes
- **THEN** the check fails with an error that Dockflare created no application

#### Scenario: Conflict that appears first

- **GIVEN** an application with a `public` override for `dockflare.example.com/api/*` appears before Dockflare's application
- **WHEN** holo checks the application
- **THEN** the check fails at the first list that holds it

#### Scenario: Application that moves to the group

- **GIVEN** the application accepted before the run still passes on the first list, and Dockflare's state shows the group `sso` applied to it only from the second poll on
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --yes`
- **THEN** holo waits for the second poll, and logs `verified`

## ADDED Requirements

### Requirement: Access group

`--group <id>` names a Dockflare access group, and SHALL conflict with `--login`. It SHALL take one ID of lowercase letters, digits and `-`. Any other value SHALL be an error before any request. The IDs `public-default-bypass` and `authenticated-default` are Dockflare's own groups, and SHALL be an error that says to make a group in Dockflare's UI.

#### Scenario: Dockflare's bypass group

- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group public-default-bypass`
- **THEN** holo fails with an error that names the group as one of Dockflare's own, and sends no request

### Requirement: Dockflare's state

With `--group`, holo SHALL read Dockflare's `state.json` from `<data_dir>/<service>`, the template's bind source of `/app/data`. Before the deployment, the resolved service SHALL bind that directory to `/app/data`, mount nothing else at or below it, and not set `STATE_FILE_PATH`. holo SHALL fail when the file is missing or has an unknown shape. It SHALL use only the group and the route's rule, and SHALL never log or print the file or its values.

#### Scenario: Setup wizard not run

- **GIVEN** the service's data directory has no `state.json`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso`
- **THEN** holo fails with an error that names the file and says to finish Dockflare's setup, and changes nothing

#### Scenario: Other values in the state

- **GIVEN** `state.json` also holds a Cloudflare token and other emails
- **WHEN** the user runs `holo -vv docker access dockflare --email me@example.com --group sso --check`
- **THEN** no output holds the token, the other emails, or `me@example.com`

### Requirement: Group in Dockflare's state

The group `<id>` SHALL exist in the state. After dropping each `deny` policy that includes only `everyone`, its policies SHALL all be `allow`, with `email` include rules that are exactly the given emails, no `exclude` rules, and at most one `login_method` rule, for an account provider, as `require` rules. Those providers become the chosen login methods; with none, every provider is. Otherwise holo SHALL fail, name the group and what differs, and change nothing.

#### Scenario: Unknown group

- **GIVEN** the state has no group `sso`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso`
- **THEN** holo fails with an error that says to make the group in Dockflare's UI, and changes nothing

#### Scenario: Group that bypasses Access

- **GIVEN** the group `sso` has a policy with the decision `bypass`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso`
- **THEN** holo fails with an error that names the group, and changes nothing

#### Scenario: Group that admits someone else

- **GIVEN** the group `sso` includes `me@example.com` and `you@example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso`
- **THEN** holo fails with an error that the group admits other people, without the addresses, and changes nothing

### Requirement: Route policy set in Dockflare's UI

With `--group`, when the state has a rule for `<hostname>` whose policy was set in Dockflare's UI, holo SHALL fail before any change, and say to revert that policy to the labels in Dockflare's UI. Dockflare ignores the labels of such a rule.

#### Scenario: Overridden route

- **GIVEN** the rule for `dockflare.example.com` has its policy set in Dockflare's UI
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso`
- **THEN** holo fails with an error that says to revert the policy in Dockflare's UI, and changes nothing

### Requirement: Saved application of the route

With `--group`, when the state's rule for `<hostname>` names an Access application, that application SHALL be the one holo accepted for the hostname, or none of the account's and the zone's applications. Otherwise holo SHALL fail before any change, because Dockflare would update that other application.

#### Scenario: Rule that names another application

- **GIVEN** the rule for `dockflare.example.com` names the application of `wiki.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso`
- **THEN** holo fails with an error that names that application, and changes nothing

### Requirement: Group unchanged during the run

With `--group`, holo SHALL read the group again on each poll of the application check. When its policies differ from those read before the deployment, the run SHALL fail, and holo SHALL stop the UI as for any failure after the deployment started.

#### Scenario: Group edited during the run

- **GIVEN** the group `sso` gains `you@example.com` after holo read it
- **WHEN** holo checks the application
- **THEN** the run fails with an error that the group changed, and holo stops the UI

### Requirement: Group labels

With `--group <id>`, the route labels SHALL be `dockflare.enable` set to `true`, `dockflare.access.groups` set to `<id>`, and empty `dockflare.access.policy`, `dockflare.access.custom_rules` and `dockflare.access.allowed_idps`. The emails are then not stored in the file.

#### Scenario: Group labels written

- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --yes`
- **THEN** the `dockflare` service in `core/dockflare/compose.local.yml` has `dockflare.access.groups` set to `sso`, and the three other access labels empty

### Requirement: Check only with a group

With `--check --group`, holo SHALL run the login check and the application check only when the local labels already are the group labels with the route on. Otherwise it SHALL log the label changes it would make and `not verified`, and exit 0 when the read-only checks pass.

#### Scenario: Route still on the custom labels

- **GIVEN** the route is on with the custom labels, and the group `sso` passes its checks
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --check`
- **THEN** holo logs the label changes and `not verified`, and exits 0

### Requirement: Login methods an application offers

An application for the hostname SHALL offer only chosen login methods when its `allowed_idps` is a non-empty subset of the chosen providers, or is empty while every provider is chosen. Each login method that one of its `allow` policies requires SHALL be one that it offers.

#### Scenario: Group without a login method

- **GIVEN** every provider is chosen, because the group requires none
- **WHEN** Dockflare's application for `dockflare.example.com` has an empty `allowed_idps`
- **THEN** holo counts it as offering only chosen login methods

#### Scenario: Application with Google only

- **GIVEN** every provider is chosen, and the application for `dockflare.example.com` offers only Google
- **WHEN** holo checks the application
- **THEN** holo counts it as offering only chosen login methods

#### Scenario: Required login method not offered

- **GIVEN** the application offers only the one-time PIN, and its only `allow` policy requires Google
- **WHEN** holo checks the application
- **THEN** the check fails, because nobody could log in
