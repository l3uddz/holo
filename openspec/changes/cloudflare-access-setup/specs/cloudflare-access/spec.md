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

It SHALL log each step as an `info` line on stderr, print nothing on stdout, and exit 0 only when the verification passes.

#### Scenario: First run on a new host

- **GIVEN** `core/dockflare` was made from the Dockflare template, `public_domain` is `example.com`, `CLOUDFLARE_API_TOKEN` is stored, and no Access application covers `example.com`'s subdomains
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo creates the backstop application for `*.example.com`, writes the route's labels, and deploys the stack
- **AND** it exits 0 once `https://dockflare.example.com/` redirects to the Access login and Dockflare's application for `dockflare.example.com` admits only `me@example.com`

#### Scenario: No email

- **WHEN** the user runs `holo docker access dockflare`
- **THEN** holo fails with an error that `--email` is required, and sends no request

### Requirement: Cloudflare API token

holo SHALL take the token from `CLOUDFLARE_API_TOKEN` in its environment when non-empty, else from `CLOUDFLARE_API_TOKEN` stored with `holo env`. Without a token, it SHALL fail before any request. The error SHALL say to store a token with `holo env set CLOUDFLARE_API_TOKEN` and name the permissions it needs.

#### Scenario: No token

- **GIVEN** no token is available
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `holo env set CLOUDFLARE_API_TOKEN` and the permissions `Zone: Zone: Read`, `Account: Access: Apps and Policies: Edit` and `Account: Access: Organizations, Identity Providers, and Groups: Read`

### Requirement: The Cloudflare token stays private

holo SHALL send the token as a bearer token only to `https://api.cloudflare.com`, over HTTPS. It SHALL follow no redirect from the API: a redirect SHALL be an error. holo SHALL never put the token or a request header in a log line, an error, or stdout, at any verbosity. An error from the API SHALL name the request, the HTTP status, and the codes and messages from Cloudflare's `errors` list.

#### Scenario: API redirect

- **GIVEN** the API answers a request with a 302
- **WHEN** holo sends that request
- **THEN** holo fails without following the redirect, and sends the token nowhere else

#### Scenario: Rejected token

- **GIVEN** the API answers 403 with the error code 10000 and the message `Authentication error`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names the request, 403, `10000` and `Authentication error`, and not the token

### Requirement: Test addresses for Cloudflare

A release build SHALL always use `https://api.cloudflare.com` and `https://<host>/`, and ignore `HOLO_CLOUDFLARE_API` and `HOLO_CLOUDFLARE_PROBE`. A debug build SHALL use `HOLO_CLOUDFLARE_API` as the API origin, and `HOLO_CLOUDFLARE_PROBE` in place of `https://<host>`, when either is an `http://` URL on `127.0.0.1` or `localhost` with no path. It SHALL then ignore proxy variables. Any other value SHALL be an error.

#### Scenario: Release build

- **GIVEN** a release build of holo
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check` with `HOLO_CLOUDFLARE_API=http://127.0.0.1:9`
- **THEN** holo sends its API requests to `https://api.cloudflare.com`

### Requirement: Service to protect

Before any request, holo SHALL check that:

- `<service>` exists in the stack and is enabled;
- its `compose.yml` is a managed file of the `dockflare` template, edited or not;
- `public_domain` is set;
- the service's `compose.local.yml`, if any, sets neither `dockflare.hostname` nor `dockflare.service`.

The route's hostname SHALL be `<service>.<public_domain>`.

#### Scenario: Service from no template

- **GIVEN** `app/web/compose.yml` has no `# holo-template:` header
- **WHEN** the user runs `holo docker access web --email me@example.com`
- **THEN** holo fails with an error that the command works only on a service made from the Dockflare template

#### Scenario: Hostname overridden

- **GIVEN** `core/dockflare/compose.local.yml` sets `dockflare.hostname`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that it supports only the template's hostname `dockflare.<public_domain>`

### Requirement: Email addresses

Each `--email` SHALL be one address of the form `local@domain`. The local part SHALL use only ASCII letters, digits and `.`, `_`, `%`, `+` and `-`. The domain SHALL have at least two DNS labels. holo SHALL reject any other value before any request, without showing it. In logs and errors, holo SHALL mask an address: it keeps the first character of the local part and the domain, as in `m***@example.com`.

#### Scenario: Address with a dollar sign

- **WHEN** the user runs `holo docker access dockflare --email 'a$b@example.com'`
- **THEN** holo fails with an error that an `--email` is not a plain email address, and the error does not contain `a$b`

### Requirement: Zone and account

holo SHALL find the zone by its name: first `public_domain`, then each parent domain, down to a name of two labels. It SHALL use the first zone found. That zone SHALL be active, and its account SHALL be the account for all later requests. If no zone is found, or the zone is not active, holo SHALL fail with an error that names `public_domain` and says that the token needs `Zone: Zone: Read` on that zone.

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

### Requirement: Login methods

holo SHALL list the account's identity providers and read only their ID, name and type. Each `--login` SHALL match one provider by name or by type, ignoring case; a name that matches none or several SHALL be an error that lists the names. Without `--login`, holo SHALL use every provider. With no provider, holo SHALL fail and say to add a login method in Cloudflare Zero Trust.

#### Scenario: Google only

- **GIVEN** the account has the providers `Google` of type `google` and `One-time PIN` of type `onetimepin`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --login google`
- **THEN** holo offers only the Google provider on the route and on a new backstop application

### Requirement: Applications that cover the route

holo SHALL list every Access application of the account, page by page, and leave out bookmark applications. A destination covers the route when its host is the route's hostname, or a wildcard pattern that matches it, where `*` matches characters other than a dot. A destination with a path covers that path of the host. holo SHALL read the host and path from each application's destinations, its domain, and its self-hosted domains.

#### Scenario: Application in a later page

- **GIVEN** the account has 60 applications, and the API returns them in pages of 50, with a bypass application for `dockflare.example.com` on the second page
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo finds that application and fails

### Requirement: Applications that stop the setup

holo SHALL stop with an error that names the application and its destination, and change nothing, when an application:

- covers a path of the route's hostname;
- covers the hostname through a wildcard other than `*.<public_domain>`;
- covers the hostname exactly, unless it is named `DockFlare-<hostname>`, which is the application that Dockflare manages for the route;
- is one of two or more applications for exactly `*.<public_domain>`.

#### Scenario: Another application for the hostname

- **GIVEN** an application named `admin` covers `dockflare.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `admin` and `dockflare.example.com`, and creates nothing

#### Scenario: Dockflare's own application

- **GIVEN** the route was turned on before, and Dockflare's application `DockFlare-dockflare.example.com` covers `dockflare.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo accepts that application

### Requirement: Wildcard backstop

An application for exactly `*.<public_domain>` SHALL serve as the backstop when every one of its policies requires a login. A policy that requires no login has the decision `bypass` or `non_identity`, or an include rule `everyone`. holo SHALL stop at a backstop with such a policy. With no backstop, holo SHALL create one: a self-hosted application for `*.<public_domain>` that offers the chosen login methods and has one new policy that allows only the given emails.

#### Scenario: Backstop that bypasses Access

- **GIVEN** an application for `*.example.com` has a policy with the decision `bypass`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that the application for `*.example.com` lets visitors in without a login

#### Scenario: Existing backstop

- **GIVEN** an application for `*.example.com` has one policy that allows `me@example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo uses it, logs its name, and creates no application

### Requirement: Confirm each change

Before each change, holo SHALL log what it will do and ask `<question> [y/N]` on stderr, then read one line from stdin. Only `y` or `yes`, ignoring case, confirms. Any other answer SHALL stop holo with an error that says what was changed. The question for a new backstop SHALL say that it asks for a login on every first-level subdomain of `<public_domain>` that has no application of its own.

#### Scenario: Declined backstop

- **GIVEN** no backstop exists, and the user answers `n` to the question about the new backstop
- **WHEN** the user runs `holo docker access dockflare --email me@example.com` in a terminal
- **THEN** holo fails with an error that nothing was changed, and writes no file

### Requirement: Confirmation without a terminal

With `--yes`, holo SHALL ask nothing and make every change. Without `--yes`, when stdin is not a terminal, holo SHALL fail after the read-only checks and before the first change, with an error that says to run it in a terminal or pass `--yes`.

#### Scenario: No terminal

- **GIVEN** stdin is not a terminal
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo runs the read-only checks, then fails with an error that says to run it in a terminal or pass `--yes`, and changes nothing

### Requirement: Route labels

holo SHALL set these labels in the service's `compose.local.yml`, as `holo docker override` does, and keep the file's other content:

- `dockflare.enable`: `true`;
- `dockflare.access.groups`: empty;
- `dockflare.access.policy`: `custom`;
- `dockflare.access.custom_rules`: a JSON list of one `allow` policy named `holo-owner` that includes each given email;
- `dockflare.access.allowed_idps`: the chosen providers' IDs, joined by commas.

The emails are thus stored in `compose.local.yml`.

#### Scenario: Labels written

- **GIVEN** the chosen provider has the ID `idp-1`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** the `dockflare` service in `core/dockflare/compose.local.yml` has `dockflare.access.custom_rules` set to `[{"name":"holo-owner","decision":"allow","include":[{"email":{"email":"me@example.com"}}]}]` and `dockflare.access.allowed_idps` set to `idp-1`

### Requirement: Labels already set

When all five labels already have these values, holo SHALL log that the labels are set and skip the step without a question.

#### Scenario: Second run

- **GIVEN** the labels were written by an earlier run with the same `--email` and `--login`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo does not change `compose.local.yml`

### Requirement: Deploy

After the labels, holo SHALL deploy the stack as `holo docker up` does, after a confirmation that names the stack.

#### Scenario: Deployed

- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo runs the same `docker` commands as `holo docker up` for the stack

### Requirement: Login check

After the deployment, holo SHALL request `https://<hostname>/` without a token, without a login, and without following redirects, every 5 seconds for up to 3 minutes:

- a redirect to a host that ends in `.cloudflareaccess.com` SHALL pass;
- a connection error, a timeout, a 404 or a 5xx status SHALL be retried;
- any other answer SHALL fail at once.

#### Scenario: Dockflare answers

- **GIVEN** `https://dockflare.example.com/` answers 302 to `/login`
- **WHEN** holo checks the login
- **THEN** the check fails

#### Scenario: Route not reachable yet

- **GIVEN** the hostname does not resolve for one minute, then redirects to `example.cloudflareaccess.com`
- **WHEN** holo checks the login
- **THEN** the check passes

### Requirement: Login check that runs out of time

If no answer passes or fails within 3 minutes, holo SHALL fail with an error that the route could not be checked. It SHALL leave the service running and say to run the command again with `--check`.

#### Scenario: Host never resolves

- **GIVEN** the hostname does not resolve for 3 minutes
- **WHEN** holo checks the login
- **THEN** holo fails with an error that names `--check`, and runs no `docker stop`

### Requirement: Application check

After the login check passes, holo SHALL list the applications again, every 5 seconds for up to 2 minutes, until exactly one application covers the hostname exactly. That application SHALL offer exactly the chosen providers. Each of its policies SHALL have the decision `allow`, and include only email rules for the given addresses. A wrong application SHALL fail at once. With none, holo SHALL fail when the time is up and say that the backstop protects the route meanwhile.

#### Scenario: Group that Dockflare does not know

- **GIVEN** Dockflare published the route but created no application, so only the backstop covers `dockflare.example.com`
- **WHEN** holo checks the application for 2 minutes
- **THEN** it fails with an error that Dockflare created no application, and that the backstop protects the route meanwhile

### Requirement: Stop on a failed check

When the login check or the application check fails, except when the time is up, holo SHALL run `docker stop <service>`. It SHALL then fail with an error that names what failed, says the UI is stopped, and points to the README's steps for stopping the route at once. A failure of `docker stop` SHALL be in that error.

#### Scenario: UI without a login

- **GIVEN** `https://dockflare.example.com/` answers 200 after the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo runs `docker stop dockflare` and fails

### Requirement: Check only

With `--check`, holo SHALL run only the read-only checks and log the changes it would make. When the route is already on and the labels match, it SHALL also run the login check and the application check. It SHALL never change a file, an application or a container, even when a check fails. It SHALL exit 0 when every check it ran passes, even when changes are still needed.

#### Scenario: Route not on yet

- **GIVEN** the checks pass, and the route is off
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs the changes it would make, changes nothing, and exits 0

#### Scenario: Failed check without a stop

- **GIVEN** the route is on, and `https://dockflare.example.com/` answers 200
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names `docker stop dockflare`, and runs no `docker` command

### Requirement: API data holo reads

holo SHALL read only the fields it needs from Cloudflare's answers, and never log an identity provider's configuration or a policy's email in clear.

#### Scenario: Debug output

- **WHEN** the user runs `holo -vv docker access dockflare --email me@example.com --check`
- **THEN** no log line contains `me@example.com` or a provider's client secret
