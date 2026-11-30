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

### Requirement: Group labels

With `--group <id>`, the route labels SHALL be `dockflare.enable` set to `true`, `dockflare.access.groups` set to `<id>`, and empty `dockflare.access.policy`, `dockflare.access.custom_rules` and `dockflare.access.allowed_idps`. The emails are then not stored in the file.

#### Scenario: Group labels written

- **WHEN** the user runs `holo docker access dockflare --email me@example.com --group sso --yes`
- **THEN** the `dockflare` service in `dockflare/compose.local.yml` has `dockflare.access.groups` set to `sso`, and the three other access labels empty
