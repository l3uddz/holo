# cloudflare-access Specification

## Purpose

Define how `holo docker access` puts a Dockflare UI route behind Cloudflare Access through the Cloudflare API. It checks first, asks before each change, proves the result, and stops the UI when it cannot. It also defines how holo keeps the Cloudflare API token private.

## Requirements

### Requirement: Access setup command

`holo docker access <service>` SHALL use the address `<name>` or `<stack>/<name>` to select one service. It SHALL accept these options.

- `--email <address>`: repeatable and required;
- `--login <name>`: repeatable;
- `--group <id>`;
- `--check`;
- `--yes`.

It SHALL run the read-only checks, then the confirmed changes, then the verification, and stop at the first failure. holo's lines SHALL go to stderr, and `docker` output passes through. It SHALL exit 0 only when every step it ran passes.

#### Scenario: First run on a new host

- **GIVEN** `dockflare` was made from the Dockflare template, `public_domain` is `example.com`, `CLOUDFLARE_API_TOKEN` is stored, and no Access application covers `example.com`'s subdomains
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo creates the backstop application for `*.example.com`, writes the route's labels, and deploys the stack
- **AND** it exits 0 once `https://dockflare.example.com/` redirects to the account's Access login, and Dockflare's new application for `dockflare.example.com` admits exactly `me@example.com`

#### Scenario: No email

- **WHEN** the user runs `holo docker access dockflare`
- **THEN** holo fails with an error that `--email` is required, and sends no request

#### Scenario: Group and login method

- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --login google`
- **THEN** holo fails with an error that `--group` cannot be used with `--login`, and sends no request

### Requirement: Cloudflare API token

holo SHALL take the token from `CLOUDFLARE_API_TOKEN` in its environment when non-empty, else from `CLOUDFLARE_API_TOKEN` stored with `holo env`. Without a token, it SHALL fail before any request. The error SHALL say to store a token with `holo env set CLOUDFLARE_API_TOKEN`, and name the permissions it needs.

#### Scenario: No token

- **GIVEN** no token is available
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `holo env set CLOUDFLARE_API_TOKEN`
- **AND** the error names the permissions `Zone: Zone: Read`, `Zone: DNS: Edit`, `Zone: Access: Apps and Policies: Read`, `Account: Access: Apps and Policies: Edit`, and `Account: Access: Organizations, Identity Providers, and Groups: Read`

### Requirement: The Cloudflare token stays private

holo's own API requests SHALL send the token as a bearer token only to the API origin, which is `https://api.cloudflare.com`: the same scheme, host and port. They SHALL follow no redirect: a redirect SHALL be an error. holo SHALL never put the token, a request header, a `Location` value or a message text from Cloudflare in its own log lines, errors, or stdout, at any verbosity.

#### Scenario: API redirect

- **GIVEN** the API answers a request with a 302
- **WHEN** holo sends that request
- **THEN** holo fails without following the redirect, and sends the token nowhere else

### Requirement: API errors

An error from the API SHALL name the request, the HTTP status, and the numeric codes from Cloudflare's `errors` list. For a 401 or a 403, it SHALL add that the token may be invalid or lack a permission, and name the permissions. A 429 SHALL fail with an error that the rate limit is reached. Each request SHALL end within 30 seconds, and by the deadline of the check it belongs to.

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

- **GIVEN** `web/compose.yml` has no `# holo-template:` header
- **WHEN** the user runs `holo docker access web --email me@example.com`
- **THEN** holo fails with an error that the command works only on an unedited service from the Dockflare template

#### Scenario: Other Dockflare label

- **GIVEN** `dockflare/compose.local.yml` sets `dockflare.hostname` or `dockflare.0.hostname`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names the label, and says that the command supports only the template's route

### Requirement: Email addresses

Each `--email` SHALL be one address of the form `local@domain`. The local part SHALL use only ASCII letters, digits and `.`, `_`, `%`, `+` and `-`. The domain SHALL have at least two DNS labels. holo SHALL reject any other value before any request, without showing it. In logs and errors, holo SHALL mask an address: it keeps the first character of the local part and the domain, as in `m***@example.com`.

#### Scenario: Address with a dollar sign

- **WHEN** the user runs `holo docker access dockflare --email 'a$b@example.com'`
- **THEN** holo fails with an error that an `--email` is not a plain email address, and the error does not contain `a$b`

#### Scenario: Command line the user enters

- **GIVEN** the user starts `holo docker access dockflare --email me@example.com` from `holo tui`
- **WHEN** holo shows the command before it runs it
- **THEN** the command shows the address in clear, as a shell does, because the line the user enters is not a log (see terminal-ui)

### Requirement: Zone and account

holo SHALL find the zone by its name: first the route's hostname, then each parent domain, down to a name of two labels. It SHALL use the first zone found. That zone SHALL be active, and SHALL be `public_domain` or one of its parents; a zone for the hostname itself SHALL be an error. The zone's account SHALL serve all later requests. holo SHALL log the zone's name and ID and the account ID. With no zone, holo SHALL fail and name `Zone: Zone: Read`.

#### Scenario: Public domain below the zone apex

- **GIVEN** `public_domain` is `apps.example.com`, and the only zone is `example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo uses the zone `example.com` and its account, and the hostname `dockflare.apps.example.com`
- **AND** an `info` line names the zone `example.com`, its zone ID and its account ID

#### Scenario: Zone for the hostname

- **GIVEN** `dockflare.example.com` is a zone of its own
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that the hostname is a zone of its own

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

holo SHALL list the account's identity providers, and read only their ID, name and type. Each `--login` SHALL match one provider by name or by type, ignoring case. A name that matches none or several SHALL be an error that lists the names. Without `--login` or `--group`, holo SHALL use every provider. With `--group`, the group's policy sets them. With no provider, holo SHALL fail and say to add a login method in Cloudflare Zero Trust.

#### Scenario: Google only

- **GIVEN** the account has the providers `Google` of type `google` and `One-time PIN` of type `onetimepin`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --login google`
- **THEN** holo offers only the Google provider on the route and on a new backstop application

### Requirement: Login method names

holo SHALL show a login method by its name, or by its type when the name is blank.

#### Scenario: Login method without a name

- **GIVEN** the account has a provider of type `onetimepin` with an empty name
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs that the route admits `m***@example.com` through `onetimepin`

### Requirement: Complete lists

holo SHALL read every page of each list, and fail when it cannot show that it read them all. A page without `result_info` SHALL count as complete only when it is the first page and holds fewer items than holo asked for. A page whose `result` is not a list, page numbers or counts that disagree, including a `count` or `total_count` that differs from the items read, or a list longer than 100 pages, SHALL be an error that names the list.

#### Scenario: Inconsistent paging

- **GIVEN** the API answers page 1 of the applications with `total_pages: 2`, and page 2 with `total_pages: 1`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that it could not read every Access application

#### Scenario: Incomplete policy list

- **GIVEN** the policy list of an application that covers the route returns a full page without `result_info`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that it could not read every policy

### Requirement: Applications that cover the route

holo SHALL list the Access applications of the account and of the zone, each once by ID, except `bookmark` ones. Their destinations SHALL be the `public` entries of `destinations`, the `domain`, and, without `destinations`, the `self_hosted_domains`. An unknown destination type SHALL be an error. A destination covers the route when its host is the hostname or a wildcard that matches it, where `*` matches no dot. A destination with a path covers that path.

#### Scenario: Application in a later page

- **GIVEN** the account has 60 applications, returned in pages of 50, with a bypass application for `dockflare.example.com` on the second page
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo finds that application and fails

#### Scenario: Zone application

- **GIVEN** an application of the zone, not of the account, covers `dockflare.example.com/api`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names it

#### Scenario: Application in both lists

- **GIVEN** the account's list and the zone's list both return the wildcard application for `*.example.com`, with the same ID
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo uses it as one wildcard Access application, and does not fail because two applications cover `*.example.com`

#### Scenario: Legacy domains

- **GIVEN** an application has no `destinations`, the domain `other.example.com`, and the `self_hosted_domains` `other.example.com` and `dockflare.example.com/api`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that the application covers a path of `dockflare.example.com`

#### Scenario: Domain that differs from the destinations

- **GIVEN** an application has the destination `other.example.com` and the domain `dockflare.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo treats it as covering `dockflare.example.com`

### Requirement: Policies of a covering application

holo SHALL read the policies of each covering application from that application's policy list, with each policy's decision, its precedence when given, and its `include`, `exclude` and `require` rules. Every rule SHALL be read as an `email` rule with one address, an `everyone` rule, a `login_method` rule with one provider ID, or a rule of another kind.

holo SHALL read a rule object with more than one key as a rule of another kind.

#### Scenario: Reusable policy

- **GIVEN** the application for `*.example.com` uses a reusable policy that includes `everyone`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo reads that policy from the application's policy list, and stops at it

### Requirement: Applications that stop the setup

holo SHALL stop, name the application and its destination, and change nothing, when a covering application:

- covers a path;
- uses a wildcard other than `*.<public_domain>`;
- is not `self_hosted`;
- has an override with the behavior `public`, or `options_preflight_bypass` set;
- is one of several for `*.<public_domain>`, or for the hostname.

#### Scenario: Another wildcard

- **GIVEN** an application named `admin` covers `dock*.example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `admin` and `dock*.example.com`, and creates nothing

#### Scenario: Public path in the application

- **GIVEN** the application for `*.example.com` has a destination override with the behavior `public` for `/api/*`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that the application makes a path public

### Requirement: Existing application for the hostname

An application that covers the hostname exactly SHALL be accepted only when it already is what the run would make. It is `self_hosted`, its one destination and its `domain` are the hostname, it has no override and no `options_preflight_bypass`, it offers only chosen login methods, and its policies admit exactly the given emails. Otherwise holo SHALL stop, change nothing, name the application, and say to delete it first, unless it is Dockflare's pending application.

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

### Requirement: Policies that admit only the given emails

A set of policies SHALL admit only the given emails when some policy is `allow`, every policy is `allow` or `deny`, and each `allow` policy has a non-empty include list of `email` rules for given addresses. The test SHALL ignore `exclude` and `require` rules, which only narrow. Any other decision or rule SHALL fail it.

#### Scenario: Group rule

- **GIVEN** a policy with the decision `allow` includes a `group` rule
- **WHEN** holo checks that the policies admit only the given emails
- **THEN** the test fails

### Requirement: WARP logins

A covering application SHALL stop holo when a WARP session counts as a login for it: when its `allow_authenticate_via_warp` is `true`, or when it does not set it and the organization's is `true`.

#### Scenario: Organization allows WARP

- **GIVEN** the organization sets `allow_authenticate_via_warp` to `true`, and the backstop does not set it
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that the backstop accepts a WARP session as a login

### Requirement: Wildcard backstop

An application for exactly `*.<public_domain>` SHALL serve as the backstop when its policies admit only the given emails, and it offers only chosen login methods: a non-empty subset of them, or every one (an empty list) while every login method is chosen. holo SHALL stop at any other backstop, and say what differs. With no backstop, holo SHALL create one: a self-hosted application for `*.<public_domain>`, which offers the chosen login methods and has one new policy that allows the given emails.

#### Scenario: Backstop that bypasses Access

- **GIVEN** an application for `*.example.com` has a policy with the decision `bypass`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names the application and the policy

#### Scenario: Backstop with another login method

- **GIVEN** the user chose only Google, and the application for `*.example.com` offers every login method
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --login google`
- **THEN** holo fails with an error that the backstop offers other login methods

#### Scenario: Backstop with every login method

- **GIVEN** the application for `*.example.com` has an empty `allowed_idps`, and one policy that allows `me@example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`, without `--login`
- **THEN** holo uses it as the backstop

#### Scenario: Existing backstop

- **GIVEN** an application for `*.example.com` offers only the chosen provider, and has one policy that allows `me@example.com`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo uses it, logs its name, and creates no application

### Requirement: New backstop read back

After it creates the backstop, holo SHALL list the applications again and repeat every check. The application with the returned ID SHALL have only the destination and the domain `*.<public_domain>`. It SHALL offer exactly the chosen login methods, and its policies SHALL admit exactly the given emails. Otherwise holo SHALL fail before it writes any file, and say that the backstop exists.

#### Scenario: Creation without an answer

- **GIVEN** Cloudflare creates the backstop, but its answer never reaches holo
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that the backstop may exist and to check the Access applications, and writes no file

#### Scenario: Backstop missing after creation

- **GIVEN** Cloudflare answers the creation with an ID that the next list does not hold
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that names the ID, and writes no file and runs no `docker` command

### Requirement: Confirm each change

holo SHALL ask at most two questions, each as `<question> [y/N]` on stderr, and read one line from stdin for each. Only `y` or `yes`, ignoring case, confirms. The first question, about a new backstop, SHALL say that it asks for a login on every first-level subdomain of `<public_domain>` that has no application of its own. The second SHALL name the stack, and ask to write the route's labels and deploy. Any other answer SHALL stop holo with an error that says what was changed.

#### Scenario: Declined backstop

- **GIVEN** no backstop exists, and the user answers `n` to the first question
- **WHEN** the user runs `holo docker access dockflare --email me@example.com` in a terminal
- **THEN** holo fails with an error that nothing was changed, and writes no file

#### Scenario: Declined deployment

- **GIVEN** no backstop exists, and the user answers `y` to the first question and `n` to the second
- **WHEN** the user runs `holo docker access dockflare --email me@example.com` in a terminal
- **THEN** holo fails with an error that it created the backstop and changed nothing else

### Requirement: Confirmation without a terminal

With `--yes`, holo SHALL ask nothing and make every change. Without `--yes`, when stdin is not a terminal, holo SHALL fail after the read-only checks and before the first change, with an error that says to run it in a terminal or pass `--yes`.

#### Scenario: No terminal

- **GIVEN** stdin is not a terminal
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo runs the read-only checks, then fails with an error that says to run it in a terminal or pass `--yes`, and changes nothing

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
- **THEN** the `dockflare` service in `dockflare/compose.local.yml` has `dockflare.access.custom_rules` set to `[{"name":"holo-owner","decision":"allow","include":[{"email":{"email":"me@example.com"}}]}]`, and `dockflare.access.allowed_idps` set to `idp-1`

### Requirement: Labels already set

When all five route labels already have these values, holo SHALL leave `compose.local.yml` unchanged.

#### Scenario: Same labels

- **GIVEN** an earlier run wrote the labels with the same `--email` and `--login`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** `compose.local.yml` keeps its bytes

### Requirement: Resolved labels

Before the deployment, holo SHALL resolve the Compose configuration, without showing it, and check that:

- the service's `dockflare.*` labels are exactly the template's, with the five route labels applied;
- no other service routes to the UI;
- the service publishes port 5000 only on `127.0.0.1`;
- no container of another folder uses the stack's Compose project, as `holo docker up` checks.

Otherwise holo SHALL restore `compose.local.yml`, fail naming what differs, and start nothing.

#### Scenario: Extra route from the stack file

- **GIVEN** the stack's own `compose.yml` adds `dockflare.0.hostname: admin.example.com` to the `dockflare` service
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that names `dockflare.0.hostname`, and runs no `docker compose up`

#### Scenario: Project of another folder

- **GIVEN** a container of the stack's Compose project has the label of another folder
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that names that folder and says that holo started nothing, restores `compose.local.yml`, and runs no `docker compose up` and no `docker stop`

### Requirement: Other routes to the UI

Another service SHALL count as a route to the UI when one of its `dockflare.*` labels holds a URL whose host is the service's name, its container name or one of its network aliases. holo SHALL compare the host as Docker's DNS does: without user info or port, ignoring ASCII case and a trailing dot.

#### Scenario: Route through a network alias

- **GIVEN** the stack's `compose.yml` gives the `dockflare` service the network alias `ui`, and another service has `dockflare.service: http://UI:5000`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that names the other service, and runs no `docker compose up`

### Requirement: Deploy

After the resolved labels pass, holo SHALL deploy the stack as `holo docker up` does, also when the labels were already set. After the deployment, holo SHALL resolve the configuration again. If it differs from the one holo checked, the run SHALL fail, before the login check.

#### Scenario: Second run

- **GIVEN** an earlier run wrote the labels with the same `--email` and `--login`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo runs the same `docker` commands as `holo docker up`

#### Scenario: Files changed during the deployment

- **GIVEN** a service gains a route to the UI while the images are pulled
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo stops the UI, and fails with an error that the Compose files changed during the deployment

### Requirement: Dockflare's pending application

An application for the hostname that does not match SHALL be pending when it is named `DockFlare-<hostname>`, and its one destination and its `domain` are the hostname, such as the bypass of the template's public route. Dockflare replaces its policies from the new labels. holo SHALL log that it does not match yet, and go on. The login check SHALL then retry answers without the login, until its time runs out.

#### Scenario: Template's public route

- **GIVEN** `DockFlare-dockflare.example.com` covers only `dockflare.example.com` with a `bypass` policy for everyone, and the route answers 302 to `/login`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo deploys, waits until the route redirects to the account's login and the application admits only `me@example.com`, and logs `verified`

#### Scenario: Public application of another name

- **GIVEN** an application named `mine` covers only `dockflare.example.com` with a `bypass` policy
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names it and says to delete it

### Requirement: Login check

After the deployment, holo SHALL request `https://<hostname>/` without a token, without a login, and without following redirects, every 5 seconds for up to 3 minutes:

- a 301, 302, 303, 307 or 308 whose `Location` is an absolute `https://` URL on `auth_domain`, on the default port, SHALL pass;
- a connection error, a timeout, a 404 or a 5xx status SHALL be retried;
- any other answer SHALL fail at once.

The check SHALL fail when no answer passes within the time.

#### Scenario: Dockflare answers

- **GIVEN** no application was pending before the run, and `https://dockflare.example.com/` answers 302 to `/login`
- **WHEN** holo checks the login
- **THEN** the check fails

#### Scenario: Login of another account or port

- **GIVEN** the account's `auth_domain` is `team.cloudflareaccess.com`, and the hostname redirects to `https://other.cloudflareaccess.com/` or to `https://team.cloudflareaccess.com:8443/`
- **WHEN** holo checks the login
- **THEN** the check fails

#### Scenario: Route not reachable yet

- **GIVEN** the hostname does not resolve for one minute, then redirects to `https://team.cloudflareaccess.com/cdn-cgi/access/login`
- **WHEN** holo checks the login
- **THEN** the check passes

### Requirement: Application check

After the login check passes, holo SHALL list the applications every 5 seconds for up to 2 minutes, apply every stop rule on each list, and stop at once on a conflict. It SHALL wait only while the expected application is missing, or pending since before the run, or, with `--group`, while Dockflare's state does not show the group applied. Expected is the application accepted before the run, by ID, else a `DockFlare-<hostname>`. It SHALL pass the rule for an existing application.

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

### Requirement: Stop on a failed run

Once the deployment has started, any failure, a time-out included, SHALL make holo stop, restore, and fail:

- **Stop:** `docker stop` each running container of the service in the resolved Compose project, found by their Compose labels, then check that none runs.
- **Restore:** put back `compose.local.yml` as it was, only if it still holds what this run wrote.

The error SHALL give the cause and each step's result, and say the UI is stopped only when that was confirmed.

#### Scenario: UI without a login

- **GIVEN** `https://dockflare.example.com/` answers 200 after the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo stops the `dockflare` container by its ID, restores `compose.local.yml`, and fails with an error that the UI is stopped

#### Scenario: Project named in the Compose file

- **GIVEN** the stack's `compose.yml` sets `name: edge`, and the route answers 200 after the deployment
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo looks for the containers of the project `edge`, and stops them

#### Scenario: Deployment fails after it started containers

- **GIVEN** `docker compose up -d` fails during the deployment, after it started the container
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo stops the container, restores `compose.local.yml`, and fails

#### Scenario: Stop that fails

- **GIVEN** `docker stop` fails after a failed login check
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails with an error that the UI may still be running, and names `docker stop dockflare`

#### Scenario: File changed during the run

- **GIVEN** another command changed `compose.local.yml` after holo wrote it
- **WHEN** a check fails
- **THEN** holo leaves the file as it is, and the error says that it did not restore it

### Requirement: Deployment interruption

If holo receives SIGINT, SIGTERM, or SIGHUP during deployment or verification, it SHALL run the same cleanup as for a failed run and exit with 128 plus the signal number. A second signal SHALL end the run immediately, after writing `interrupted by <signal>; stopped at once` to stderr when stderr can take the line without waiting.

#### Scenario: Interruption while waiting for verification

- **GIVEN** holo deployed the stack and is waiting for the login or application check
- **WHEN** holo receives SIGTERM
- **THEN** holo stops waiting, stops the container, restores `compose.local.yml`, reports both cleanup results, and exits with 143

### Requirement: Check only

With `--check`, holo SHALL run only the read-only checks and log the changes it would make. When the local labels already are the ones it would write, with the route on, it SHALL also run the login and application checks. The route is on unless `compose.local.yml` sets `dockflare.enable` to `false`; another value than `true` or `false` SHALL be an error. It SHALL log `verified` only when they pass, else `not verified`. It SHALL change nothing, and exit 0 when every check it ran passes.

#### Scenario: Route not on yet

- **GIVEN** the checks pass, `compose.local.yml` does not exist, and stdin is not a terminal
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs the changes it would make and `not verified`, asks nothing, changes nothing, and exits 0

#### Scenario: Route turned off

- **GIVEN** the checks pass, and `compose.local.yml` sets `dockflare.enable` to `false`
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs `not verified: the route is off`, runs no `docker` command, and exits 0

#### Scenario: Failed check without a stop

- **GIVEN** the route is on with the labels holo would write, and `https://dockflare.example.com/` answers 200
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo fails with an error that names `docker stop dockflare`, and runs no `docker` command

### Requirement: Check plan without changes

With `--check`, when the backstop exists, the local labels already are the ones holo would write, and Dockflare's application matches, holo SHALL log `plan: nothing to change` instead of the deployment.

#### Scenario: Nothing to change

- **GIVEN** an earlier run with the same `--email` set up the route
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --check`
- **THEN** holo logs `plan: nothing to change`, announces no deployment, and logs `verified`

### Requirement: Emails and secrets stay out of logs

No line that holo itself writes SHALL contain a given email in clear, an identity provider's configuration, the token, or a `Location` value, at any verbosity. holo SHALL also mask any email address in the names it shows of login methods and applications, and in a `--login` value.

#### Scenario: Debug output

- **WHEN** the user runs `holo -vv docker access dockflare --email me@example.com --yes`, and the run deploys and then fails a check
- **THEN** no line that holo writes contains `me@example.com`, a provider's client secret, or the token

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
- **THEN** the `dockflare` service in `dockflare/compose.local.yml` has `dockflare.access.groups` set to `sso`, and the three other access labels empty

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

### Requirement: Generated files after a failed check

When a check before the deployment fails, holo SHALL put back the stack's generated files under the hidden and former names as they were before the checks, and remove each one it created. It SHALL do this before it restores `compose.local.yml`.

If holo receives SIGINT, SIGTERM, or SIGHUP during these checks, it SHALL restore the files in the same order, leave the containers alone, and exit with 128 plus the signal number. A wildcard Access application that holo already created stays in place.

#### Scenario: A failed check puts back the generated files

- **GIVEN** the stack folder holds `.compose.auto.yml`, and the stack's own `compose.yml` adds a route label to the `dockflare` service
- **WHEN** the user runs `holo docker access dockflare --email me@example.com --yes`
- **THEN** holo fails, `.compose.auto.yml` holds the same bytes as before, and no `.compose.auto.ingress.yml` exists

#### Scenario: A failed check puts back a former generated file

- **GIVEN** the stack holds a regular file named `compose.auto.yml`, and a check fails after generation
- **WHEN** holo puts the generated files back
- **THEN** `compose.auto.yml` holds its previous bytes, and any hidden generated file created during the check is gone
