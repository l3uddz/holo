# community-templates Specification

## Purpose

Define how holo finds templates in the GitHub repositories that the user lists, what a template release holds, what a template can ask, what holo checks and shows before it creates a service from one, and how it lists the templates.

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

A template's folder name SHALL be 1 to 32 lowercase letters, digits and `-`, and not the name of a built-in template. Its `template.toml` SHALL hold the string `description`: one line of 1 to 100 characters, without control characters. It MAY hold `questions`, and no other key. Its `compose.yml` SHALL be non-empty UTF-8 text that does not start with `# holo-template:`. Each of the two files SHALL be at most 256 KiB.

#### Scenario: Name of a built-in template

- **GIVEN** a repository has a template `caddy`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo uses its built-in template and sends no request

#### Scenario: Key that this holo does not know

- **GIVEN** a repository has the template `notes`, whose `template.toml` holds the key `platforms`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that names `platforms` and says that a newer holo may know it, and creates nothing

### Requirement: Ingress controllers stay built in

Ingress controllers come only from holo's built-in templates. A template whose `compose.yml` contains the text `holo.ingress.controller`, anywhere in the file, SHALL be invalid.

#### Scenario: Template for a controller

- **GIVEN** a repository has the template `traefik`, whose `compose.yml` holds `holo.ingress.controller: "direct"`
- **WHEN** the user runs `holo docker new apps/traefik --template traefik`
- **THEN** holo fails with an error that only holo's built-in templates can be ingress controllers, and creates nothing

#### Scenario: Update that adds the label

- **GIVEN** `media/plex` comes from release 1.4.0, and the `plex` of release `v1.5.0` holds `holo.ingress.controller`
- **WHEN** the user runs `holo update`
- **THEN** holo warns that the repository has no valid template `plex`, names the rule, and leaves the file unchanged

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

`holo docker new` with a repository template SHALL choose the stack and check the name as `--image` does, but refuse the stack `infra`, all before it sends a request. It SHALL write the template's text, with the service name and the answers filled in, as a managed file. It SHALL refuse a file above 1 MiB, the most that it reads of a managed file. It SHALL log the repository and the release, and say that the comments at the top of the file hold the next steps.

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

### Requirement: Questions of a template

`template.toml` MAY hold up to 20 `[[questions]]`. Each SHALL have a unique `name`, the text `ask` (one line of 1 to 200 characters, without control characters) and a `type`: `text`, `choice`, `yes-no` or `variable`. It MAY have `default` and `when`. Only a `choice` SHALL have `choices`: 2 to 20 entries with a `value` and an optional `label` of up to 100 characters. Only a `variable` MAY have `secret`, and it SHALL have no `default`. A question that breaks a rule makes the template invalid.

#### Scenario: Unknown type

- **GIVEN** a template `notes` with a question of the type `number`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that names the question and the type, and creates nothing

### Requirement: Names of questions

The name of a question SHALL be 1 to 32 lowercase letters, digits and `_`, start with a letter, and not be `name` or a word of the block syntax, such as `if` or `not`. The name of a `variable` question SHALL be one that `holo env set` accepts.

#### Scenario: Reserved variable

- **GIVEN** a template with a `variable` question called `HOLO_DATA_DIR`
- **WHEN** the user runs `holo docker new` with it
- **THEN** holo fails with an error that names the question, and creates nothing

### Requirement: Valid answers

An answer to a `text` question, and the `value` of a choice, SHALL be one line of at most 200 characters without control characters, `"` or `\`, so a template can put it between double quotes. The `value` of a choice SHALL not be empty. A `text` answer MAY be empty only when the default is empty. A `choice` answer SHALL be one of the choices, and a `yes-no` answer `yes`, `no`, `true` or `false`.

#### Scenario: Quote in an answer

- **WHEN** the user answers a `text` question with `a"b`
- **THEN** holo says that an answer cannot hold `"`, and asks again

### Requirement: Defaults of questions

A `default` SHALL be a valid answer, and in `template.toml` a `yes-no` default SHALL be `true` or `false`. In the default of a `text` question, holo SHALL replace `[[ name ]]` with the service name.

#### Scenario: Default with the service name

- **GIVEN** the question `hostname` has the default `[[ name ]].${HOLO_PUBLIC_DOMAIN}`
- **WHEN** the user runs `holo docker new media/plex-kids --template plex` and takes the default
- **THEN** the answer is `plex-kids.${HOLO_PUBLIC_DOMAIN}`, and Compose fills in the domain at `holo docker up`

### Requirement: Conditional questions

`when` SHALL name one or more earlier `choice` or `yes-no` questions, each with one of its answers. holo SHALL ask the question only when all of them have that answer. A question that it does not ask has no answer, also when it has a default.

#### Scenario: Hostname only for Caddy

- **GIVEN** the question `hostname` has `when = { expose = "caddy" }`
- **WHEN** the user answers `lan` to `expose`
- **THEN** holo does not ask for the hostname

### Requirement: Placeholders in a template

holo SHALL replace `[[ name ]]` in a template's `compose.yml` with the service name, and `[[ <question> ]]` with the answer as it was given, or `true` or `false` for `yes-no`. It SHALL not read placeholders in an answer. It SHALL leave all other text as it is, such as `${MEDIA_DIR}` and `{{upstreams 32400}}`. A name without an answer SHALL be an error.

#### Scenario: Image and read-only mount

- **GIVEN** a template with `image: "plexinc/pms-docker:[[ image ]]"` and `read_only: [[ media_read_only ]]`
- **WHEN** the answers are `plexpass` and yes
- **THEN** the file holds `image: "plexinc/pms-docker:plexpass"` and `read_only: true`

#### Scenario: Placeholder without an answer

- **GIVEN** a template that uses `[[ hostname ]]` also when `hostname` is not asked
- **WHEN** the user runs `holo docker new` with it and answers `lan`
- **THEN** holo fails with an error that names the template, the repository and the line, and creates nothing

### Requirement: Blocks in a template

A template SHALL choose between lines with `[% if <condition> %]`, `[% elif <condition> %]`, `[% else %]` and `[% endif %]`. A condition can compare an answer with `==` and `!=`, and use `and`, `or`, `not` and parentheses. Between `[% raw %]` and `[% endraw %]`, holo SHALL change nothing. Each tag SHALL stand alone on its line, which holo SHALL leave out of the file. Any other tag, and a block without its end, SHALL make the template invalid.

#### Scenario: Ports or a route

- **GIVEN** a template with `ports` in `[% if expose == "lan" %]` and `labels` after `[% else %]`
- **WHEN** the answer to `expose` is `lan`
- **THEN** the file holds the `ports`, and neither the `labels` nor a line with `[%`

#### Scenario: Loop

- **GIVEN** a template with the line `[% for port in ports %]`
- **WHEN** the user runs `holo docker new` with it
- **THEN** holo fails with an error that names the line and the tags that a template can use, and creates nothing

### Requirement: Ask for answers

When stdin and stderr are terminals, `holo docker new` SHALL ask the questions in order on stderr, after its other checks and before it creates anything. It SHALL show the default, which Enter takes, and the choices with their numbers and labels. It SHALL take the value of a choice or its number, where a value wins. After an invalid answer, it SHALL say why and ask again. At the end of the input, it SHALL fail and create nothing.

#### Scenario: Take the defaults

- **GIVEN** every question of `plex` has a default
- **WHEN** the user runs `holo docker new media/plex --template plex` in a terminal and presses Enter at each question
- **THEN** holo creates the service with the defaults

#### Scenario: Stop at a question

- **WHEN** the user presses Ctrl+D or Ctrl+C at a question
- **THEN** holo exits with a failure, and creates and stores nothing

### Requirement: Answers on the command line

`--set <question>=<answer>`, which can repeat, SHALL answer a question that holo then does not ask. It needs `--template` with a template from a repository. holo SHALL fail and create nothing for a question that the template does not have or that its `when` leaves out, a question named twice, an invalid answer, or a `variable` question, for which the error names `holo env set`.

#### Scenario: Answer one question

- **WHEN** the user runs `holo docker new media/plex --template plex --set expose=caddy` in a terminal
- **THEN** holo asks every other question, and not `expose`

#### Scenario: Unknown question

- **WHEN** the user runs `holo docker new media/plex --template plex --set colour=red`
- **THEN** holo fails with an error that lists the questions of `plex`, asks nothing, and creates nothing

### Requirement: Answers without a terminal

Without a terminal, holo SHALL use the default of each question that `--set` does not answer, and log each such question with its answer. When a question has no default, it SHALL fail with one error that names each question that needs an answer, its choices and the form `--set <question>=<answer>`, and create nothing.

#### Scenario: Missing answer

- **GIVEN** `expose` has no default
- **WHEN** a script runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that names `--set expose=<answer>` with the choices `lan` and `caddy`, and creates nothing

### Requirement: Questions for a variable

A `variable` question asks for a value that the whole host shares, such as `MEDIA_DIR`. holo SHALL ask it only when neither its environment, `holo env` nor the stack's `.env` sets that variable. After it creates the service, holo SHALL store the value as `holo env set` does. It SHALL not show the input of a question with `secret = true`. It SHALL never write the value to the service's file or a log line.

#### Scenario: Variable not set yet

- **GIVEN** `plex` has the `variable` question `MEDIA_DIR`, which is not set
- **WHEN** the user runs `holo docker new media/plex --template plex` in a terminal and answers `/srv/media`
- **THEN** `holo env get MEDIA_DIR` prints `/srv/media`, and `plex/compose.yml` holds `${MEDIA_DIR` and not `/srv/media`

#### Scenario: Variable already set

- **GIVEN** `holo env` stores `MEDIA_DIR`
- **WHEN** the user creates a second service from `plex`
- **THEN** holo does not ask for `MEDIA_DIR`

### Requirement: Variable without a value

When the user gives no value for a `variable` question, or when there is no terminal, holo SHALL create the service, and log a note that names `holo env set <name>`.

#### Scenario: Script

- **GIVEN** `plex` has the `variable` question `MEDIA_DIR`, which is not set
- **WHEN** a script runs `holo docker new media/plex --template plex` with every other question answered
- **THEN** holo creates the service and tells the user to run `holo env set MEDIA_DIR`

### Requirement: Stored answers

After the header, a file from a repository SHALL have a comment line that says that holo manages the file and that changes belong in `compose.local.yml`. When the template asked questions, the next line SHALL be `# holo-answers: ` and a JSON object of the answers, in the order of the questions. Answers of `variable` questions SHALL not be in it. Both lines count for the checksum.

#### Scenario: Answers in the file

- **WHEN** the user creates `media/plex` with the answers `plexpass` to `image`, `lan` to `expose` and yes to `media_read_only`
- **THEN** the third line of `plex/compose.yml` is `# holo-answers: {"image":"plexpass","expose":"lan","media_read_only":true}`

### Requirement: Change the answers of a service

`holo docker configure [<stack>/]<name>` SHALL read the latest release of the repository that the service's file records, ask the template's questions again with the current answers as defaults, and rewrite the file. `--set`, the rules without a terminal, the checks with Compose and the list of access SHALL work as for `holo docker new`. It SHALL not change `compose.local.yml`, run no other `docker` command, and say to run `holo docker up <stack>`.

#### Scenario: From LAN to Caddy

- **GIVEN** `media/plex` has the answers `plexpass` and `lan`
- **WHEN** the user runs `holo docker configure media/plex --set expose=caddy`
- **THEN** holo asks the other questions, offers `plexpass` as the default for `image`, rewrites `plex/compose.yml` with the labels, and says to run `holo docker up media`

#### Scenario: Same answers

- **GIVEN** the release did not change the template
- **WHEN** the user runs `holo docker configure media/plex` and presses Enter at each question
- **THEN** holo leaves the file unchanged, and says that nothing changed

### Requirement: Services that cannot be configured

`holo docker configure` SHALL fail and change nothing for a file that does not come from a repository in `template_repos`, a template without questions, a latest release that is older than the one in the header, and stored answers that holo cannot read. It SHALL also refuse an edited file, unless the user gives `--force`.

#### Scenario: Built-in template

- **WHEN** the user runs `holo docker configure infra/caddy`
- **THEN** holo fails with an error that the service has no questions and that points to `holo docker override`

#### Scenario: Edited file

- **GIVEN** the user edited `plex/compose.yml` by hand
- **WHEN** the user runs `holo docker configure media/plex`
- **THEN** holo asks nothing, leaves the file unchanged, and fails with an error that names `compose.local.yml` and `--force`

### Requirement: Check a template with Compose

Before it creates a service from a repository template, holo SHALL read the rendered file with `docker compose config --no-interpolate`, so a variable that is not set does not matter. It SHALL fail and create nothing when Compose refuses the file, with the message of Compose. It SHALL do the same when the file does not define the service `<name>`, or when the name of another service is not a lowercase DNS label of at most 63 characters that starts with `<name>-`.

#### Scenario: Service with another name

- **GIVEN** a template `plex` that defines the service `database`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that names `database` and the repository, and creates nothing

#### Scenario: Helper name too long

- **GIVEN** a template `notes` that defines `[[ name ]]-database`
- **WHEN** the user runs `holo docker new` with a name of 55 characters and `--template notes`
- **THEN** holo fails with an error that names the helper and the limit of 63 characters, and creates nothing

#### Scenario: Variable not set

- **GIVEN** a template with `${MEDIA_DIR:?run holo env set MEDIA_DIR}`, and `MEDIA_DIR` is not set
- **WHEN** the user runs `holo docker new` with it
- **THEN** holo creates the service, and a later `holo docker up` stops with that hint

### Requirement: Compose names of repository templates

`holo docker new` SHALL refuse a Compose service name of a repository template that the stack already uses, for a service folder or in another template file. It SHALL also refuse a new service, from any source, with a name that an existing file from a repository defines in that stack. When Compose cannot read such an existing file, holo SHALL log a warning that names its service, and skip it.

#### Scenario: Helper name in use

- **GIVEN** a template `notes` that defines `[[ name ]]` and `[[ name ]]-db`, and the stack `apps` has the service `notes-db`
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

After it creates a service from a repository template, holo SHALL log one note that lists the access that each Compose service in the file asks for, with the values as the file writes them. With nothing to list, it SHALL log no note. The kinds of access are: published ports; devices; the Docker socket; bind mounts from outside `${HOLO_DATA_DIR}/`, marked when read-only; `privileged`; added capabilities; the host's network, PID or IPC namespace; and no `user`.

#### Scenario: Port, media folder and no user

- **GIVEN** a template that publishes `127.0.0.1:32400:32400`, mounts `${HOLO_DATA_DIR}/[[ name ]]` and, read-only, `${MEDIA_DIR:?run holo env set MEDIA_DIR}`, and sets no `user`
- **WHEN** the user runs `holo docker new media/plex --template plex`
- **THEN** stderr lists the port, the read-only `MEDIA_DIR` mount and the missing `user`, and does not list the mount below `${HOLO_DATA_DIR}`

#### Scenario: Docker socket

- **GIVEN** a template that mounts `/var/run/docker.sock`
- **WHEN** the user creates a service from it
- **THEN** stderr says that the service gets the Docker socket, which can control the host

#### Scenario: Other ways to write a mount

- **GIVEN** a template that mounts `$MEDIA_DIR:/media`, `~/data:/data` and `${HOLO_DATA_DIR}/../other:/other`
- **WHEN** the user creates a service from it
- **THEN** stderr lists the three mounts as the file writes them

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

`holo docker templates --json` SHALL print an array of objects with the text fields `template`, `source`, `version` and `description`, in the order of the plain list. `source` is `built-in` or the repository. `version` is the version of a built-in template or the release of the repository. The array `questions` SHALL hold each question with the fields of its `template.toml`, and be empty for a template without questions.

#### Scenario: JSON

- **GIVEN** release `v1.4.0` of `l3uddz/holo-templates` has `plex`
- **WHEN** the user runs `holo docker templates --json`
- **THEN** the array has an object with `"template": "plex"`, `"source": "l3uddz/holo-templates"` and `"version": "1.4.0"`

#### Scenario: Questions for a script

- **GIVEN** `plex` asks `expose` with the choices `lan` and `caddy`
- **WHEN** the user runs `holo docker templates --json`
- **THEN** the `questions` of `plex` hold an object with `"name": "expose"`, `"type": "choice"` and both choices, so a script knows what `--set` takes
