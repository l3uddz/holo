# Spec Delta

## Purpose

Define how `holo docker access` puts a Dockflare UI route behind Cloudflare Access through the Cloudflare API. It checks first, asks before each change, proves the result, and stops the UI when it cannot. It also defines how holo keeps the Cloudflare API token private.

## ADDED Requirements

### Requirement: Access setup command

`holo docker access <service>` SHALL act on one service of one stack, chosen by the stack options. Its options SHALL be:

- `--email <address>`: repeatable and required;
- `--login <name>`: repeatable;
- `--check`;
- `--yes`.

It SHALL run in this order and stop at the first failure:

1. the read-only checks;
2. the changes, each one confirmed;
3. the verification.

It SHALL log each step as an `info` line on stderr, print nothing on stdout, and exit 0 only when every step it ran passes.

#### Scenario: First run on a new host

- **GIVEN** `core/dockflare` was made from the Dockflare template, `public_domain` is `example.com`, `CLOUDFLARE_API_TOKEN` is stored, and no Access application covers `example.com`'s subdomains
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo creates the backstop application for `*.example.com`, writes the route's labels, and deploys the stack
- **AND** it exits 0 once `https://dockflare.example.com/` redirects to the account's Access login, and Dockflare's application for `dockflare.example.com` admits only `me@example.com`

#### Scenario: No email

- **WHEN** the user runs `holo docker access dockflare`
- **THEN** holo fails with an error that `--email` is required, and sends no request

### Requirement: Cloudflare API token

holo SHALL take the token from `CLOUDFLARE_API_TOKEN` in its environment when non-empty, else from `CLOUDFLARE_API_TOKEN` stored with `holo env`. Without a token, it SHALL fail before any request. The error SHALL say to store a token with `holo env set CLOUDFLARE_API_TOKEN`, and name the permissions it needs.

#### Scenario: No token

- **GIVEN** no token is available
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `holo env set CLOUDFLARE_API_TOKEN`
- **AND** the error names the permissions `Zone: Zone: Read`, `Zone: Access: Apps and Policies: Read`, `Account: Access: Apps and Policies: Edit`, and `Account: Access: Organizations, Identity Providers, and Groups: Read`

### Requirement: The Cloudflare token stays private

holo SHALL send the token as a bearer token only to the API origin, which is `https://api.cloudflare.com`: the same scheme, host and port. It SHALL follow no redirect from the API; a redirect SHALL be an error. holo SHALL never put the token, a request header, a `Location` value or a message text from Cloudflare in a log line, an error, or stdout, at any verbosity.

#### Scenario: API redirect

- **GIVEN** the API answers a request with a 302
- **WHEN** holo sends that request
- **THEN** holo fails without following the redirect, and sends the token nowhere else

### Requirement: API errors

An error from the API SHALL name the request, the HTTP status, and the numeric codes from Cloudflare's `errors` list. For a 401 or a 403, it SHALL add that the token may be invalid or lack a permission, and name the permissions. A 429 SHALL fail with an error that the rate limit is reached.

#### Scenario: Rejected token

- **GIVEN** the API answers 403 with the error code 10000 and a message
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names the request, 403, `10000` and the permissions
- **AND** the error contains neither the token nor the message

### Requirement: Test addresses for Cloudflare

A release build SHALL always use `https://api.cloudflare.com` and `https://<host>/`, and ignore `HOLO_CLOUDFLARE_API` and `HOLO_CLOUDFLARE_PROBE`. A debug build SHALL use `HOLO_CLOUDFLARE_API` as the API origin, and `HOLO_CLOUDFLARE_PROBE` in place of `https://<host>`, when either is an `http://` URL on `127.0.0.1` or `localhost` with no path. It SHALL then ignore proxy variables. Any other value SHALL be an error.

#### Scenario: Release build

- **GIVEN** a release build of holo
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check` with `HOLO_CLOUDFLARE_API=http://127.0.0.1:9`
- **THEN** holo sends its API requests to `https://api.cloudflare.com`

### Requirement: Service to protect

Before any request, holo SHALL check that:

- `<service>` exists in the stack and is enabled;
- its `compose.yml` is an unedited managed file of the `dockflare` template;
- `public_domain` is set;
- the service's `compose.local.yml`, if any, sets no `dockflare.*` label other than the five route labels that this command writes.

The route's hostname SHALL be `<service>.<public_domain>`.

#### Scenario: Service from no template

- **GIVEN** `app/web/compose.yml` has no `# holo-template:` header
- **WHEN** the user runs `holo docker access web --email me@example.com`
- **THEN** holo fails with an error that the command works only on an unedited service from the Dockflare template

#### Scenario: Other Dockflare label

- **GIVEN** `core/dockflare/compose.local.yml` sets `dockflare.hostname` or `dockflare.0.hostname`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names the label, and says that the command supports only the template's route

### Requirement: Email addresses

Each `--email` SHALL be one address of the form `local@domain`. The local part SHALL use only ASCII letters, digits and `.`, `_`, `%`, `+` and `-`. The domain SHALL have at least two DNS labels. holo SHALL reject any other value before any request, without showing it. In logs and errors, holo SHALL mask an address: it keeps the first character of the local part and the domain, as in `m***@example.com`.

#### Scenario: Address with a dollar sign

- **WHEN** the user runs `holo docker access dockflare --email 'a$b@example.com'`
- **THEN** holo fails with an error that an `--email` is not a plain email address, and the error does not contain `a$b`

### Requirement: Zone and account

holo SHALL find the zone by its name: first the route's hostname, then each parent domain, down to a name of two labels. It SHALL use the first zone found, so a delegated child zone wins over its parent. That zone SHALL be active, and its account SHALL be the account for all later requests. If no zone is found, or the zone is not active, holo SHALL fail with an error that names the hostname and says that the token needs `Zone: Zone: Read` on its zone.

#### Scenario: Public domain below the zone apex

- **GIVEN** `public_domain` is `apps.example.com`, and the only zone is `example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo uses the zone `example.com` and its account, and the hostname `dockflare.apps.example.com`

### Requirement: Token verification

holo SHALL verify the token with the account's token verification endpoint. If that request fails with 401, 403 or 404, it SHALL then try the user token verification endpoint. The token's status SHALL be `active`. Otherwise holo SHALL fail with an error that names the status.

#### Scenario: User token

- **GIVEN** the account endpoint answers 401, and the user endpoint answers with the status `active`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** the token is verified

### Requirement: Access login domain

holo SHALL read the account's Zero Trust organization and its `auth_domain`, such as `team.cloudflareaccess.com`. Without one, holo SHALL fail and say to set up Cloudflare Zero Trust for the account.

#### Scenario: No organization

- **GIVEN** the account has no Zero Trust organization
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that says to set up Cloudflare Zero Trust

### Requirement: Login methods

holo SHALL list the account's identity providers, and read only their ID, name and type. Each `--login` SHALL match one provider by name or by type, ignoring case. A name that matches none or several SHALL be an error that lists the names. Without `--login`, holo SHALL use every provider. With no provider, holo SHALL fail and say to add a login method in Cloudflare Zero Trust.

#### Scenario: Google only

- **GIVEN** the account has the providers `Google` of type `google` and `One-time PIN` of type `onetimepin`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --login google`
- **THEN** holo offers only the Google provider on the route and on a new backstop application

### Requirement: Complete lists

holo SHALL read every page of each list, and fail when it cannot show that it read them all: when a page lacks `result_info`, its counts disagree, or holo reaches 100 pages. The error SHALL name the list.

#### Scenario: Inconsistent paging

- **GIVEN** the API answers page 1 of the applications with `total_pages: 2`, and page 2 with `total_pages: 1`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that it could not read every Access application

### Requirement: Applications that cover the route

holo SHALL list the Access applications of the account and of the zone, leaving out `bookmark` applications. An application's destinations SHALL be its `public` entries of `destinations`, or else its `domain`. A destination covers the route when its host is the hostname, or a wildcard pattern that matches it, where `*` matches characters other than a dot. A destination with a path covers that path. holo SHALL read each covering application's policies from its policy list.

#### Scenario: Application in a later page

- **GIVEN** the account has 60 applications, returned in pages of 50, with a bypass application for `dockflare.example.com` on the second page
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo finds that application and fails

#### Scenario: Zone application

- **GIVEN** an application of the zone, not of the account, covers `dockflare.example.com/api`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names it

### Requirement: Applications that stop the setup

holo SHALL stop, name the application and its destination, and change nothing, when a covering application:

- covers a path;
- uses a wildcard other than `*.<public_domain>`;
- is not `self_hosted`;
- has an override with the behavior `public`, or `options_preflight_bypass` set;
- is one of several for `*.<public_domain>`;
- covers the hostname exactly, and is not Dockflare's own application.

#### Scenario: Another application for the hostname

- **GIVEN** an application named `admin` covers `dockflare.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `admin` and `dockflare.example.com`, and creates nothing

#### Scenario: Public path in the application

- **GIVEN** the application for `*.example.com` has a destination override with the behavior `public` for `/api/*`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that the application makes a path public

### Requirement: Dockflare's own application

An application that covers the hostname exactly SHALL be accepted only when three things hold before the run: it is named `DockFlare-<hostname>`, it is of type `self_hosted`, and the service's `compose.local.yml` sets `dockflare.enable` to `true`. Otherwise holo SHALL stop, name the application, and say to delete it, or to wait until Dockflare's grace period removes it.

#### Scenario: Route turned on before

- **GIVEN** `core/dockflare/compose.local.yml` sets `dockflare.enable: "true"`, and `DockFlare-dockflare.example.com` covers `dockflare.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo accepts that application

#### Scenario: Application left from another host

- **GIVEN** `core/dockflare/compose.local.yml` does not exist, and `DockFlare-dockflare.example.com` covers `dockflare.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names the application, and changes nothing

### Requirement: Policies that admit only the given emails

A set of policies SHALL admit only the given emails when it has at least one policy with the decision `allow`, and every policy has the decision `allow` or `deny`. Each `allow` policy SHALL include only `email` rules, each for one of the given addresses. holo SHALL treat any other decision, rule or missing field as not admitting only the given emails.

#### Scenario: Group rule

- **GIVEN** a policy with the decision `allow` includes a `group` rule
- **WHEN** holo checks the policies
- **THEN** they do not admit only the given emails

### Requirement: Wildcard backstop

An application for exactly `*.<public_domain>` SHALL serve as the backstop when its policies admit only the given emails. holo SHALL stop at a backstop whose policies do not, and say which policy differs. With no backstop, holo SHALL create one: a self-hosted application for `*.<public_domain>` that offers the chosen login methods, with one new policy that allows only the given emails. After it creates one, holo SHALL list the applications again and repeat every check before the next step.

#### Scenario: Backstop that bypasses Access

- **GIVEN** an application for `*.example.com` has a policy with the decision `bypass`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names the application and the policy

#### Scenario: Existing backstop

- **GIVEN** an application for `*.example.com` has one policy that allows `me@example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo uses it, logs its name, and creates no application

### Requirement: Confirm each change

holo SHALL ask at most two questions, each as `<question> [y/N]` on stderr, and read one line from stdin for each. Only `y` or `yes`, ignoring case, confirms. The first question, about a new backstop, SHALL say that it asks for a login on every first-level subdomain of `<public_domain>` that has no application of its own. The second SHALL name the stack, and ask to write the route's labels and deploy. Any other answer SHALL stop holo with an error that says what was changed.

#### Scenario: Declined backstop

- **GIVEN** no backstop exists, and the user answers `n` to the first question
- **WHEN** the user runs `holo docker access dockflare --email me@example.com` in a terminal
- **THEN** holo fails with an error that nothing was changed, and writes no file

### Requirement: Confirmation without a terminal

With `--yes`, holo SHALL ask nothing and make every change. Without `--yes`, when stdin is not a terminal, holo SHALL fail after the read-only checks and before the first change, with an error that says to run it in a terminal or pass `--yes`.

#### Scenario: No terminal

- **GIVEN** stdin is not a terminal
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo runs the read-only checks, then fails with an error that says to run it in a terminal or pass `--yes`, and changes nothing

### Requirement: Route labels

After the second confirmation, holo SHALL set these labels in `compose.local.yml`, as `holo docker override` does:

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

### Requirement: Labels already set

When all five route labels already have these values, holo SHALL leave `compose.local.yml` unchanged.

#### Scenario: Same labels

- **GIVEN** an earlier run wrote the labels with the same `--email` and `--login`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** `compose.local.yml` keeps its bytes

### Requirement: Deploy

After the labels, holo SHALL deploy the stack as `holo docker up` does, also when the labels were already set.

#### Scenario: Second run

- **GIVEN** an earlier run wrote the labels with the same `--email` and `--login`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo leaves `compose.local.yml` unchanged, and runs the same `docker` commands as `holo docker up`

### Requirement: Login check

After the deployment, holo SHALL request `https://<hostname>/` without a token, without a login, and without following redirects, every 5 seconds for up to 3 minutes:

- a redirect to `https://<auth_domain>/` or a path below it SHALL pass;
- a connection error, a timeout, a 404 or a 5xx status SHALL be retried;
- any other answer SHALL fail at once.

The check SHALL fail when no answer passes within the time.

#### Scenario: Dockflare answers

- **GIVEN** `https://dockflare.example.com/` answers 302 to `/login`
- **WHEN** holo checks the login
- **THEN** the check fails

#### Scenario: Login of another account

- **GIVEN** the account's `auth_domain` is `team.cloudflareaccess.com`, and the hostname redirects to `other.cloudflareaccess.com`
- **WHEN** holo checks the login
- **THEN** the check fails

#### Scenario: Route not reachable yet

- **GIVEN** the hostname does not resolve for one minute, then redirects to `team.cloudflareaccess.com`
- **WHEN** holo checks the login
- **THEN** the check passes

### Requirement: Application check

After the login check passes, holo SHALL list the applications again, every 5 seconds for up to 2 minutes, until an application covers the hostname exactly. It SHALL then repeat every check of the read-only step. Dockflare's application SHALL offer exactly the chosen providers, and its policies SHALL admit only the given emails. The check SHALL fail on a wrong application at once, and when no application appears within the time.

#### Scenario: Group that Dockflare does not know

- **GIVEN** Dockflare published the route but created no application, so only the backstop covers `dockflare.example.com`
- **WHEN** holo checks the application for 2 minutes
- **THEN** the check fails with an error that Dockflare created no application

### Requirement: Stop on a failed run

Once the deployment has started, any failure SHALL make holo do three things: run `docker compose stop <service>` for the stack, restore `compose.local.yml` to what it was before the run, and fail. This covers a failed deployment, a failed check, and a check that runs out of time. The error SHALL name what failed and say that the UI is stopped. It SHALL point to the README's steps for stopping the route at once. If the stop or the restore fails, the error SHALL say so.

#### Scenario: UI without a login

- **GIVEN** `https://dockflare.example.com/` answers 200 after the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo runs `docker compose stop dockflare`, restores `compose.local.yml`, and fails

#### Scenario: Deployment fails after it started containers

- **GIVEN** `docker image prune` fails during the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo runs `docker compose stop dockflare`, restores `compose.local.yml`, and fails

### Requirement: Check only

With `--check`, holo SHALL run only the read-only checks and log the changes it would make. When `compose.local.yml` sets `dockflare.enable` to `true`, it SHALL also run the login check and the application check against the given emails and login methods. It SHALL log `verified` only when they pass, and `not verified` when they did not run. It SHALL never change a file, an application or a container. It SHALL exit 0 when every check it ran passes.

#### Scenario: Route not on yet

- **GIVEN** the checks pass, and the route is off
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs the changes it would make and `not verified`, changes nothing, and exits 0

#### Scenario: Failed check without a stop

- **GIVEN** the route is on, and `https://dockflare.example.com/` answers 200
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names `docker stop dockflare`, and runs no `docker` command

### Requirement: Emails and secrets stay out of logs

No log line, error or stdout line SHALL contain a given email in clear, an identity provider's configuration, the token, or a `Location` value, at any verbosity.

#### Scenario: Debug output

- **WHEN** the user runs `holo -vv docker access dockflare --email me@example.com --check`
- **THEN** no output line contains `me@example.com`, a provider's client secret, or the token
