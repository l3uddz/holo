# community-templates Specification

## Purpose

Define how holo finds templates in the GitHub repositories that the user lists, what a template release holds, what holo checks and shows before it creates a service from one, and how it lists the templates.

## ADDED Requirements

### Requirement: Template repositories

holo SHALL take templates only from its built-in templates and from the repositories in `template_repos`, in the order of that list. The default list SHALL be `l3uddz/holo-templates`. holo SHALL ask GitHub only for repositories in the list. It SHALL follow the redirect that GitHub gives for a renamed repository, as it does for a plugin.

#### Scenario: Default list

- **GIVEN** `template_repos` is not set
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo reads the latest release of `l3uddz/holo-templates`

#### Scenario: Added repository

- **GIVEN** the user ran `holo config set template_repos l3uddz/holo-templates,example/templates`, and only `example/templates` has the template `notes`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo reads `l3uddz/holo-templates`, then `example/templates`, and creates the service from `example/templates`

### Requirement: Template release

holo SHALL read a repository's latest release with the token, redirect, rate-limit and privacy rules of `holo update`. Its tag SHALL be `vMAJOR.MINOR.PATCH`, and it SHALL have the assets `holo-templates.tar.gz` and `SHA256SUMS`. holo SHALL use the archive only when its SHA-256 matches its line in `SHA256SUMS`. To list templates and to create a service, this SHALL work on every platform that holo runs on.

#### Scenario: Wrong checksum

- **GIVEN** the SHA-256 of `holo-templates.tar.gz` differs from its line in `SHA256SUMS`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that the checksum does not match, and creates nothing

#### Scenario: Tag in another form

- **GIVEN** the latest release of `l3uddz/holo-templates` is tagged `latest`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that names the repository and the tag, and creates nothing

### Requirement: Template archive

Each template SHALL be a top-level folder of the archive that holds the regular files `compose.yml` and `template.toml`. holo SHALL ignore every other entry, write nothing of them to disk, and read the archive to its end. It SHALL refuse an archive that is above a fixed size limit, packed or inflated.

#### Scenario: Other files in the archive

- **GIVEN** the archive also holds `README.md`, `plex/README.md`, `../plex/compose.yml` and a link `plex/extra`
- **WHEN** holo reads the archive
- **THEN** it uses only `plex/compose.yml` and `plex/template.toml`

### Requirement: Valid templates

A template's folder name SHALL be 1 to 32 lowercase letters, digits and `-`, and not the name of a built-in template. Its `template.toml` SHALL hold the string `description`: one line of 1 to 100 characters, without control characters. holo SHALL ignore other keys. Its `compose.yml` SHALL be non-empty UTF-8 text that does not start with `# holo-template:`. Each of the two files SHALL be at most 256 KiB.

#### Scenario: Name of a built-in template

- **GIVEN** a repository has a template `caddy`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo uses its built-in template and sends no request

### Requirement: Invalid templates

A template that breaks a rule SHALL not affect the other templates. holo SHALL leave it out of the list with a warning that names the template, the repository and the rule, and fail with the same facts when the user asks for that template.

#### Scenario: One broken template in the list

- **GIVEN** a repository has the valid template `plex` and the template `notes` without a `template.toml`
- **WHEN** the user runs `holo docker templates`
- **THEN** stdout lists `plex`, stderr has a warning that names `notes`, and holo exits with 0

#### Scenario: File over the limit

- **GIVEN** a repository has the valid template `plex` and the template `notes` with a `compose.yml` of 300 KiB
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo creates the service, because only `notes` is invalid

#### Scenario: Broken template asked for

- **GIVEN** a repository has the template `notes` without a `template.toml`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that `notes` has no `template.toml`, does not try the next repository, and creates nothing

### Requirement: Find a template by name

`--template <template>` SHALL use a built-in template of that name, without a request. Otherwise it SHALL read the repositories in order and use the first one that has the template. When holo cannot read a repository, it SHALL fail and not try the next one, so a failure never changes which repository provides a template.

#### Scenario: Two repositories with the same template

- **GIVEN** `template_repos` is `l3uddz/holo-templates,example/templates`, and both have `plex`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo creates the service from `l3uddz/holo-templates`

#### Scenario: Earlier repository unreachable

- **GIVEN** the same list, and the API answers 404 for `l3uddz/holo-templates`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that names `l3uddz/holo-templates`, and creates nothing

### Requirement: Name the repository of a template

`--template <owner>/<repo>/<template>` SHALL read only that repository, which SHALL be in `template_repos`. holo SHALL compare repository names without regard to ASCII case, and use the spelling of the list.

#### Scenario: Named repository

- **GIVEN** `template_repos` is `l3uddz/holo-templates,example/templates`, and both have `plex`
- **WHEN** the user runs `holo docker new media/plex --template example/templates/plex`
- **THEN** holo creates the service from `example/templates`, and sends no request to `l3uddz/holo-templates`

#### Scenario: Repository not in the list

- **GIVEN** `template_repos` is not set
- **WHEN** the user runs `holo docker new media/plex --template example/templates/plex`
- **THEN** holo fails with an error that tells the user to run `holo config set template_repos l3uddz/holo-templates,example/templates` if they trust that repository, sends no request, and creates nothing

### Requirement: Service from a repository template

`holo docker new` with a repository template SHALL choose the stack and check the name as `--image` does, but refuse the stack `infra`, all before it sends a request. It SHALL replace each `__NAME__` in the template's `compose.yml` with the service name, and write the result as a managed file. It SHALL refuse a result above 1 MiB, the most that it reads of a managed file. It SHALL log the repository and the release, and say that the comments at the top of the file hold the next steps.

#### Scenario: New service

- **GIVEN** the stack `media` is registered, and the latest release of `l3uddz/holo-templates` is `v1.4.0` with the template `plex`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo creates `plex/compose.yml` in `media`, logs that it came from `l3uddz/holo-templates` 1.4.0, and creates no `compose.local.yml`

#### Scenario: Infra stack

- **WHEN** the user runs `holo docker new infra/plex --template plex`
- **THEN** holo fails with an error that a template from a repository needs a stack for apps, sends no request, and creates nothing

#### Scenario: Only infra registered

- **GIVEN** `infra` is the only registered stack
- **WHEN** the user runs `holo docker new plex --template plex`
- **THEN** holo fails with an error that names `holo stack new <name>` and does not suggest `holo docker new infra/plex`, and creates nothing

#### Scenario: Several services from one template

- **GIVEN** `media/plex` comes from the template `plex`
- **WHEN** the user runs `holo docker new media/plex-kids --template plex`
- **THEN** holo creates a second service, whose Compose service is `plex-kids`

### Requirement: Check a template with Compose

Before it creates a service from a repository template, holo SHALL read the rendered file with `docker compose config --no-interpolate`, so a variable that is not set does not matter. It SHALL fail and create nothing when Compose refuses the file, with the message of Compose. It SHALL do the same when the file does not define the service `<name>`, or when the name of another service is not a lowercase DNS label of at most 63 characters that starts with `<name>-`.

#### Scenario: Service with another name

- **GIVEN** a template `plex` that defines the service `database`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that names `database` and the repository, and creates nothing

#### Scenario: Helper name too long

- **GIVEN** a template `notes` that defines `__NAME__-database`
- **WHEN** the user runs `holo docker new` with a name of 55 characters and `--template notes`
- **THEN** holo fails with an error that names the helper and the limit of 63 characters, and creates nothing

#### Scenario: Variable not set

- **GIVEN** a template with `${MEDIA_DIR:?run holo env set MEDIA_DIR}`, and `MEDIA_DIR` is not set
- **WHEN** the user runs `holo docker new` with it
- **THEN** holo creates the service, and a later `holo docker up` stops with that hint

### Requirement: Compose names of repository templates

`holo docker new` SHALL refuse a Compose service name of a repository template that the stack already uses, for a service folder or in another template file. It SHALL also refuse a new service, from any source, with a name that an existing file from a repository defines in that stack. When Compose cannot read such an existing file, holo SHALL log a warning that names its service, and skip it.

#### Scenario: Helper name in use

- **GIVEN** a template `notes` that defines `__NAME__` and `__NAME__-db`, and the stack `apps` has the service `notes-db`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that the stack `apps` already uses `notes-db`, and creates nothing

#### Scenario: New service with the name of a helper

- **GIVEN** `apps/notes` comes from that template
- **WHEN** the user runs `holo docker new apps/notes-db --image postgres:17`
- **THEN** holo fails with an error that the service `notes` defines `notes-db`, and creates nothing

#### Scenario: Existing file that Compose cannot read

- **GIVEN** `apps/notes` comes from that template, and its `compose.yml` is no longer valid
- **WHEN** the user runs `holo docker new apps/web --image nginx:1.27`
- **THEN** holo warns that it did not check the names of `notes`, and creates `web`

### Requirement: Show the access of a template

After it creates a service from a repository template, holo SHALL log one note that lists the access that each Compose service in the file asks for, with the values as the file writes them. With nothing to list, it SHALL log no note. The kinds of access are: published ports; devices; the Docker socket; bind mounts from outside `${HOLO_DATA_DIR}/`, marked when read-only; `privileged`; added capabilities; the host's network, PID or IPC namespace; the label `holo.ingress.controller`; and no `user`.

#### Scenario: Port, media folder and no user

- **GIVEN** a template that publishes `127.0.0.1:32400:32400`, mounts `${HOLO_DATA_DIR}/__NAME__` and, read-only, `${MEDIA_DIR:?run holo env set MEDIA_DIR}`, and sets no `user`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** stderr lists the port, the read-only `MEDIA_DIR` mount and the missing `user`, and does not list the mount below `${HOLO_DATA_DIR}`

#### Scenario: Docker socket

- **GIVEN** a template that mounts `/var/run/docker.sock`
- **WHEN** the user creates a service from it
- **THEN** stderr says that the service gets the Docker socket, which can control the host

#### Scenario: Other ways to write a mount and a label

- **GIVEN** a template that mounts `$MEDIA_DIR:/media`, `~/data:/data` and `${HOLO_DATA_DIR}/../other:/other`, and writes `labels: ["holo.ingress.controller=direct"]`
- **WHEN** the user creates a service from it
- **THEN** stderr lists the three mounts as the file writes them, and the label

### Requirement: List templates

`holo docker templates` SHALL print one line for each template on stdout, in aligned columns: the value for `--template`, the source and the description. The built-in templates SHALL come first, with the source `built-in`, then the templates of each repository in list order, and by name within one.

#### Scenario: Two repositories

- **GIVEN** `l3uddz/holo-templates` has `plex`, and `example/templates` has `notes` and `plex`
- **WHEN** the user runs `holo docker templates` with both in the list
- **THEN** stdout lists `dockflare`, `caddy` and `autoheal`, then `plex`, then `notes` and `example/templates/plex`

### Requirement: Listed names work

`holo docker templates` SHALL list the short name of a template only when `--template` with that name gives that template. Otherwise, such as when an earlier repository has a valid or an invalid template of that name, it SHALL list `<owner>/<repo>/<template>`.

#### Scenario: Hidden by an invalid template

- **GIVEN** `l3uddz/holo-templates` has an invalid `notes`, and `example/templates` has a valid one
- **WHEN** the user runs `holo docker templates` with both in the list
- **THEN** stdout lists `example/templates/notes`, and not `notes`

### Requirement: List templates when a repository fails

When holo cannot read a repository, `holo docker templates` SHALL log an error that names it, list the other templates, and exit with 1. It SHALL list each template of a later repository as `<owner>/<repo>/<template>`, because a search by name stops at the failed one. After a rate limit, it SHALL send no more requests.

#### Scenario: No network

- **GIVEN** the GitHub API cannot be reached
- **WHEN** the user runs `holo docker templates`
- **THEN** stdout lists the built-in templates, stderr has an error for each repository, and holo exits with 1

#### Scenario: First repository fails

- **GIVEN** the API answers 404 for `l3uddz/holo-templates`, and `example/templates` has `notes`
- **WHEN** the user runs `holo docker templates` with both in the list
- **THEN** stdout lists the built-in templates and `example/templates/notes`, and holo exits with 1

### Requirement: List templates as JSON

`holo docker templates --json` SHALL print an array of objects with the text fields `template`, `source`, `version` and `description`, in the order of the plain list. `source` is `built-in` or the repository. `version` is the version of a built-in template or the release of the repository.

#### Scenario: JSON

- **GIVEN** release `v1.4.0` of `l3uddz/holo-templates` has `plex`
- **WHEN** the user runs `holo docker templates --json`
- **THEN** the array has an object with `"template": "plex"`, `"source": "l3uddz/holo-templates"` and `"version": "1.4.0"`
