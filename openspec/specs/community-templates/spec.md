# community-templates Specification

## Purpose

Define how holo finds templates in the GitHub repositories that the user lists, what a template release holds, what a template can ask, what holo checks and shows before it creates a service from one, and how it lists the templates.

## Requirements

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

A template's folder name SHALL be 1 to 32 lowercase letters, digits and `-`, not start with `-`, and not be the name of a built-in template. Its `template.toml` SHALL hold the string `description`: one line of 1 to 100 characters, without control characters. It MAY hold `questions`, and no other key. Its `compose.yml` SHALL be non-empty UTF-8 text that does not start with `# holo-template:`. Each of the two files SHALL be at most 256 KiB.

#### Scenario: Name of a built-in template

- **GIVEN** a repository has a template `caddy`
- **WHEN** the user runs `holo docker new caddy --template caddy`
- **THEN** holo uses its built-in template and sends no request

#### Scenario: Key that this holo does not know

- **GIVEN** a repository has the template `notes`, whose `template.toml` holds the key `platforms`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that names `platforms` and says that a newer holo may know it, and creates nothing

### Requirement: A template is one file

A template SHALL have no raw `include:` line; rendered `compose.yml` SHALL be one document with no BOM or bare CR/NEL/LS/PS, each column-0 line blank, `#`, standalone leading `---`/trailing `...` (spaces/tabs/`#`), or a plain/simply quoted key + `:` not `include`/`<<` (no `&`,`!`,`*`,`%`,`?`,`-`, flow, indented roots, `\` escapes). Nested `include` stays allowed. Compose checks SHALL read no `.env`/`COMPOSE_ENV_FILES`, fetch nothing, and keep only file and line on env errors.

#### Scenario: File from a URL

- **GIVEN** a template whose service has `extends` with the `file` `https://example.com/app.git`
- **WHEN** an author runs `holo docker templates check` on its folder
- **THEN** holo rejects the template without invoking Compose, sends no request, and exits with 1

#### Scenario: Top-level include spellings and disallowed top-level YAML syntax

- **GIVEN** a template `compose.yml` whose top level uses `"include":`, `'include':`, `"incl\x75de":`, `&a include:`, `!!str include:`, `<<: *a`, `{include: [...]}`, `? include`, `--- {include: [...]}`, a second document after `---` or `...` with indented `include:`, a leading UTF-8 BOM, a bare CR/NEL/LS/PS line break, an indented top-level key, or a placeholder that renders to top-level `include:`
- **WHEN** the user checks, renders, creates, configures, or updates a service from the template
- **THEN** holo rejects the template without writing it or invoking Compose

#### Scenario: Nested include key stays valid

- **GIVEN** a template `compose.yml` that has a nested `include:` key under a service (such as `develop.watch`) and no top-level `include`
- **WHEN** an author runs `holo docker templates check` on its folder
- **THEN** holo does not reject it for `include`

### Requirement: Ingress controllers stay built in

Ingress controllers come only from holo's built-in templates. A template whose raw or rendered `compose.yml` contains `holo.ingress.controller` (literally or after YAML 1.2 escape decoding, including escaped line breaks), a verbatim `!<...>` tag, or any `!`-token that URI percent-decodes to `!!binary` SHALL be invalid. Compose checks (`templates check`, `new`, `configure`) SHALL also refuse parsed label keys equal to it or with a prefix of it before `$`.

#### Scenario: Template for a controller

- **GIVEN** a repository has the template `traefik`, whose `compose.yml` holds `holo.ingress.controller: "direct"`
- **WHEN** the user runs `holo docker new apps/traefik --template traefik`
- **THEN** holo fails with an error that only holo's built-in templates can be ingress controllers, and creates nothing

#### Scenario: Escaped controller label

- **GIVEN** a repository template defines `"holo.ingress.\x63ontroller": "direct"`, `{"K":&c "holo.ingress.\x63ontroller"}`, tight-window incomplete escapes before a valid escape (`{'\U': 1,"\x68olo.ingress.controller": direct}`, `['\u',"\x68olo.ingress.controller=direct"]`, `{'\x6': a, "\x68olo.ingress.controller": direct}`), or a list label split across an escaped line break (`- "holo.ingress.\` followed by a newline and indented `controller=direct"`)
- **WHEN** the user checks, renders, creates, configures, or updates a service from the template
- **THEN** holo rejects the template without writing it

#### Scenario: YAML binary tag

- **GIVEN** a repository template uses `!!binary`, a percent-escaped form (`!!bin%61ry`, `!%21binary`, `!%21bin%61ry`), a verbatim tag (`!<tag:yaml.org,2002:binary>`, `!<!!binary>`), a tab-separated/tab-indented flow form (`-\t!!binary …`, `{?\t!!binary …}`, `[a=b,\n\t!!binary …]`), or an adjacent-colon flow form (`{"K":!!binary &c …}` with `{*c : direct}`, `{'K':!<tag:yaml.org,2002:binary> &c …}`)
- **WHEN** the user checks, renders, creates, configures, or updates a service from the template
- **THEN** holo rejects the template without writing it

#### Scenario: Valid YAML tags and template syntax stay allowed

- **GIVEN** a repository template uses `!!str`, `!override`, `!reset`, `!reset "50%"`, a raw control line `[% if mode !=x%]`, or a plain scalar containing `!word%` (such as `command: echo done !now 100%`)
- **WHEN** the user checks, renders, creates, configures, or updates a service from the template
- **THEN** holo does not reject it under the controller or binary-tag rule

#### Scenario: Variable-interpolated controller label

- **GIVEN** a repository template defines a list label `- "${CTRL_KEY}=direct"`, `- "${A:-holo.ingress}${B:-.controller}=direct"`, or `"${A:-holo.ingress.controller}"`
- **WHEN** the user checks, creates, or configures a service from the template
- **THEN** holo rejects the template and creates or writes nothing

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

`template.toml` MAY hold up to 20 `[[questions]]`. Each SHALL have a unique `name`, the text `ask` (one line of 1 to 200 characters, without control characters) and a `type`: `text`, `choice`, `yes-no` or `variable`. It MAY have `when` and, except a `variable`, `default`. A question that breaks a rule, or has a key that its type does not have, makes the template invalid.

#### Scenario: Unknown type

- **GIVEN** a template `notes` with a question of the type `number`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that names the question and the type, and creates nothing

### Requirement: Keys of a question type

A `choice` SHALL have `choices`: 2 to 20 entries with unique `value` strings and an optional `label` of up to 100 characters. A `text` question without a `default` SHALL have `example`, a valid answer that holo shows as a hint and that `holo docker templates check` uses. A `variable` MAY have `secret`, which is `true` or `false`.

#### Scenario: Text without a default or an example

- **GIVEN** a template `notes` with a `text` question `port` that has neither `default` nor `example`
- **WHEN** the user runs `holo docker new apps/notes --template notes`
- **THEN** holo fails with an error that `port` needs one of them, and creates nothing

#### Scenario: Duplicate choice values

- **GIVEN** a template `notes` with a `choice` question listing two entries with the same `value`
- **WHEN** an author runs `holo docker templates check` or a user runs `holo docker new`
- **THEN** holo rejects the template with an error naming the duplicate choice value

### Requirement: Names of questions

The name of a `variable` question SHALL be one that `holo env set` accepts. The name of any other question SHALL be 1 to 32 lowercase letters, digits and `_`, start with a letter, and not be `name` or a word of the block syntax, such as `if` or `not`.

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

`when` SHALL name one or more earlier `choice` or `yes-no` questions, each with one of its answers: the `value` of a choice as text, or `true` or `false`. holo SHALL ask the question only when all of them have that answer. A question that it does not ask has no answer, also when it has a default.

#### Scenario: Hostname only for Caddy

- **GIVEN** the question `hostname` has `when = { expose = "caddy" }`
- **WHEN** the user answers `lan` to `expose`
- **THEN** holo does not ask for the hostname

### Requirement: Placeholders in a template

holo SHALL replace `[[ name ]]` in a template's `compose.yml` with the service name, and `[[ <question> ]]` with the answer as it was given, or `true` or `false` for `yes-no`. It SHALL not read placeholders in an answer. It SHALL leave all other text as it is, such as `${MEDIA_DIR}`, `${#LIST}` and `{{upstreams 32400}}`. A name without an answer SHALL be an error.

#### Scenario: Image and read-only mount

- **GIVEN** a template with `image: "plexinc/pms-docker:[[ image ]]"` and `read_only: [[ media_read_only ]]`
- **WHEN** the answers are `plexpass` and yes
- **THEN** the file holds `image: "plexinc/pms-docker:plexpass"` and `read_only: true`

#### Scenario: Placeholder without an answer

- **GIVEN** a template that uses `[[ hostname ]]` also when `hostname` is not asked
- **WHEN** the user runs `holo docker new` with it and answers `lan`
- **THEN** holo fails with an error that names the template, the repository and the line, and creates nothing

### Requirement: A placeholder holds one name

Outside `[% raw %]`, a `[[` that does not start one name and its `]]` on the same line SHALL make the template invalid.

#### Scenario: Text across lines in a placeholder

- **GIVEN** a template where `[[ "` starts a text that ends on a later line, with `[% raw %]` in between
- **WHEN** the user runs `holo docker new` with it
- **THEN** holo fails with an error that names the line and says that `[[ ]]` must hold one name, and creates nothing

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

When stdin and stderr are terminals, `holo docker new` SHALL ask the questions in order on stderr, after its other checks and before it creates anything. It SHALL show the default, which Enter takes, and the choices with their numbers and labels. It SHALL take the value of a choice or its number, where a value wins, and also `y` and `n`. After an invalid answer, it SHALL say why and ask again. At the end of the input, it SHALL fail and create nothing.

#### Scenario: Take the defaults

- **GIVEN** every question of `plex` has a default
- **WHEN** the user runs `holo docker new media/plex --template plex` in a terminal and presses Enter at each question
- **THEN** holo creates the service with the defaults

#### Scenario: Stop at a question

- **WHEN** the user presses Ctrl+D or Ctrl+C at a question
- **THEN** holo exits with a failure, and creates and stores nothing

### Requirement: Answers on the command line

`--set <question>=<answer>`, which can repeat, SHALL answer a question that holo then does not ask. It needs `--template` with a template that has questions. holo SHALL fail and create nothing for a question that the template does not have or that its `when` leaves out, a question named twice, an invalid answer, or a `variable` question, for which the error names `holo env set`. No error SHALL repeat the answer, or an argument that names no question of the template.

#### Scenario: Answer one question

- **WHEN** the user runs `holo docker new media/plex --template plex --set expose=caddy` in a terminal
- **THEN** holo asks every other question, and not `expose`

#### Scenario: Unknown question

- **WHEN** the user runs `holo docker new media/plex --template plex --set colour=red`
- **THEN** holo fails with an error that lists the questions of `plex`, asks nothing, and creates nothing

#### Scenario: Secret on the command line

- **GIVEN** `plex` has the `variable` question `PLEX_CLAIM`
- **WHEN** the user runs `holo docker new media/plex --template plex` with `--set PLEX_CLAIM=example-value`, `--set example-value` or `--set PLEX_CLAIM example-value`
- **THEN** holo fails, creates nothing, and stderr holds no `example-value`, also with `-vv`

#### Scenario: Invalid built-in --set creates no infra stack

- **GIVEN** `infra` is not registered yet
- **WHEN** the user runs `holo docker new caddy --template caddy --set http3=maybe`
- **THEN** holo fails with an invalid-answer error that does not repeat `maybe`, creates no service, and does not create or register `infra`

### Requirement: Answers without a terminal

Without a terminal, holo SHALL use the default of each question that `--set` does not answer, and log each such question with its answer. When a question other than a `variable` has no default, it SHALL fail with one error that names each such question, its choices and the form `--set <question>=<answer>`, and create nothing.

#### Scenario: Missing answer

- **GIVEN** `expose` has no default
- **WHEN** a script runs `holo docker new media/plex --template plex`
- **THEN** holo fails with an error that names `--set expose=<answer>` with the choices `lan` and `caddy`, and creates nothing

### Requirement: Questions for a variable

A `variable` question asks for a value that the whole host shares, such as `MEDIA_DIR`. holo SHALL ask it only when neither its environment, `holo env` nor the stack's `.env` sets that variable. It SHALL not show the input of a question with `secret = true`. It SHALL never write the value to the service's file or a log line.

#### Scenario: Variable not set yet

- **GIVEN** `plex` has the `variable` question `MEDIA_DIR`, which is not set
- **WHEN** the user runs `holo docker new media/plex --template plex` in a terminal and answers `/srv/media`
- **THEN** `holo env get MEDIA_DIR` prints `/srv/media`, and `plex/compose.yml` holds `${MEDIA_DIR` and not `/srv/media`

#### Scenario: Variable already set

- **GIVEN** `holo env` stores `MEDIA_DIR`
- **WHEN** the user creates a second service from `plex`
- **THEN** holo does not ask for `MEDIA_DIR`

### Requirement: Store the variables

After every other check and before it writes the service's file, holo SHALL store all values of `variable` questions in one write of the env file. When that fails, holo SHALL fail, and neither store a value nor write the service's file. When writing the service's file then fails, the values stay, and the next run does not ask for them.

#### Scenario: Env file that holo cannot write

- **GIVEN** `plex` has two `variable` questions that are not set, and holo cannot write `env.toml`
- **WHEN** the user runs `holo docker new media/plex --template plex` in a terminal and answers both
- **THEN** holo fails with an error that names the file, stores neither value, and creates no service

### Requirement: Variable without a value

When the user gives no value for a `variable` question, or when there is no terminal, holo SHALL create the service, and log a note that names `holo env set <name>`.

#### Scenario: Script

- **GIVEN** `plex` has the `variable` question `MEDIA_DIR`, which is not set
- **WHEN** a script runs `holo docker new media/plex --template plex` with every other question answered
- **THEN** holo creates the service and tells the user to run `holo env set MEDIA_DIR`

### Requirement: Stored answers

After the header, a file from a repository SHALL have a comment line that says that holo manages the file and that changes belong in `compose.local.yml`. The next line SHALL be `# holo-answers: ` and a JSON object of the answers on one line, in the order of the questions. Values of `variable` questions SHALL not be in it. Both lines count for the checksum.

#### Scenario: Answers in the file

- **WHEN** the user creates `media/plex` with the answers `plexpass` to `image`, `lan` to `expose` and yes to `media_read_only`
- **THEN** the third line of `plex/compose.yml` is `# holo-answers: {"image":"plexpass","expose":"lan","media_read_only":true}`

#### Scenario: Template without questions

- **WHEN** the user creates a service from a template without questions
- **THEN** the third line of its `compose.yml` is `# holo-answers: {}`

### Requirement: Change the answers of a service

`holo docker configure [<stack>/]<name>` SHALL read the latest repository release or built-in template, ask the template's questions again with the current answers as defaults, and rewrite the file. `--set`, non-terminal rules, and for repository templates Compose checks and access disclosure SHALL work as for `holo docker new`. It SHALL not change `compose.local.yml`, run no other `docker` command, and say to run `holo docker up <stack>`.

#### Scenario: From LAN to Caddy

- **GIVEN** `media/plex` has the answers `plexpass` and `lan`
- **WHEN** the user runs `holo docker configure media/plex --set expose=caddy`
- **THEN** holo asks the other questions, offers `plexpass` as the default for `image`, rewrites `plex/compose.yml` with the labels, and says to run `holo docker up media`

#### Scenario: Same answers

- **GIVEN** the release did not change the template
- **WHEN** the user runs `holo docker configure media/plex` and presses Enter at each question
- **THEN** holo leaves the file unchanged, and says that nothing changed

### Requirement: Stored answers that are not valid any more

When the latest template no longer takes a stored answer, `holo docker configure` SHALL say so and ask that question without a default. Without a terminal, that question SHALL need `--set`. It SHALL drop the answer of a question that is gone.

#### Scenario: Choice that is gone

- **GIVEN** `media/plex` has the answer `beta` to `image`, and the latest release no longer offers `beta`
- **WHEN** a script runs `holo docker configure media/plex` without `--set`
- **THEN** holo leaves the file unchanged, and fails with an error that names `--set image=<answer>` and the choices

### Requirement: Variables when configuring

`holo docker configure` SHALL ask a `variable` question that applies and that is not set, and store its value also when the file does not change. It SHALL not ask for a variable that is set.

#### Scenario: Service made by a script

- **GIVEN** a script created `media/plex`, and `MEDIA_DIR` is not set
- **WHEN** the user runs `holo docker configure media/plex` in a terminal, keeps every answer, and gives `/srv/media` for `MEDIA_DIR`
- **THEN** holo stores `MEDIA_DIR`, and leaves `plex/compose.yml` unchanged

### Requirement: Services that cannot be configured

`holo docker configure` SHALL fail and change nothing for an unmanaged file, an unlisted repository, an unknown built-in template, a template without any question (`dockflare`, `autoheal`, or a questionless repository template), and a release or built-in version older than the header. It SHALL also refuse an edited file, unless the user gives `--force`. With `--force`, it SHALL replace the file also when the answers stay the same, and ask without stored answers when it cannot read their line.

#### Scenario: Built-in template

- **WHEN** the user runs `holo docker configure infra/dockflare`
- **THEN** holo fails with an error that the service has no questions and that points to `holo docker override`

#### Scenario: Edited file

- **GIVEN** the user edited `plex/compose.yml` by hand
- **WHEN** the user runs `holo docker configure media/plex`
- **THEN** holo asks nothing, leaves the file unchanged, and fails with an error that names `compose.local.yml` and `--force`

#### Scenario: Damaged answers

- **GIVEN** the user broke the line `# holo-answers:` by hand
- **WHEN** the user runs `holo docker configure media/plex --force` in a terminal
- **THEN** holo says that it cannot read the old answers, asks the questions with the defaults of the template, and rewrites the file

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

`holo docker new` and `configure` SHALL refuse a Compose service name of a repository template that the stack already uses, for a service folder or in another template file. It SHALL also refuse a new service, from any source, with a name that an existing file from a repository defines in that stack. When Compose cannot read such an existing file, holo SHALL log a warning that names its service, and skip it.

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

#### Scenario: Configure a service with a helper

- **GIVEN** `apps/notes` comes from that template
- **WHEN** the user runs `holo docker configure apps/notes`
- **THEN** holo does not count `notes` and `notes-db` of that service as names in use

### Requirement: Configure a service with a renamed folder

When a user renamed the folder of a service by hand, `holo docker configure` SHALL refuse the service name that the file records if another service folder of that stack has that name.

#### Scenario: Folder with the old name

- **GIVEN** the user renamed the folder `apps/notes` to `apps/notes-old` by hand, and the stack has a new folder `apps/notes`
- **WHEN** the user runs `holo docker configure apps/notes-old`
- **THEN** holo fails with an error that the service name `notes` is taken, and leaves the file unchanged

### Requirement: Show the access of a template

After creating a service from a repository template, holo SHALL log one note listing the access each Compose service asks for, as written, or log none if empty. Access kinds are: published ports; devices; Docker socket; bind mounts (also through a named volume) outside `${HOLO_DATA_DIR}/`, marked if read-only; top-level `secrets`/`configs` `file:` mounts; `volumes_from`; `privileged`; added capabilities; host or `container:` network, PID, or IPC namespaces; and no `user`.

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

#### Scenario: File-backed secrets, configs, volumes_from, and container namespaces

- **GIVEN** a template that mounts a top-level secret with `file: /etc/shadow`, uses `volumes_from: ["other"]`, and sets `network_mode: "container:vpn"`
- **WHEN** the user creates a service from it
- **THEN** stderr discloses the host file secret, `volumes_from`, and the `container:` namespace sharing

### Requirement: Access behind a variable

The list SHALL include what another variable in the file can cause: a mount below `${HOLO_DATA_DIR}/` with a variable in the rest of its path, a named volume with a variable in its options, and a network, PID or IPC setting that a variable can make `host`. It SHALL also include a mount of the whole data folder.

#### Scenario: Socket and host network

- **GIVEN** a template that mounts `${HOLO_DATA_DIR}/${SUB:-..}/var/run/docker.sock` and sets `network_mode: "${NET:-host}"`
- **WHEN** the user creates a service from it
- **THEN** stderr says that the service gets the Docker socket, and that it uses the host's network when `${NET:-host}` is `host`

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

`holo docker templates --json` SHALL print an array of objects with the text fields `template`, `source`, `version` and `description`, in the order of the plain list. `source` is `built-in` or the repository. `version` is the version of a built-in template or the release of the repository. The array `questions` SHALL hold each question with the keys of its `template.toml`, for both built-in and repository templates.

#### Scenario: JSON

- **GIVEN** release `v1.4.0` of `l3uddz/holo-templates` has `plex`
- **WHEN** the user runs `holo docker templates --json`
- **THEN** the array has an object with `"template": "plex"`, `"source": "l3uddz/holo-templates"` and `"version": "1.4.0"`

#### Scenario: Questions for a script

- **GIVEN** `plex` asks `expose` with the choices `lan` and `caddy`
- **WHEN** the user runs `holo docker templates --json`
- **THEN** the `questions` of `plex` hold an object with `"name": "expose"`, `"type": "choice"` and both choices, so a script knows what `--set` takes

#### Scenario: Built-in Caddy question in JSON

- **WHEN** the user runs `holo docker templates --json`
- **THEN** the object for `"template": "caddy"` has `"source": "built-in"` and a `questions` entry with `"name": "http3"`, `"type": "yes-no"`, and `"default": false`
- **AND** the objects for `dockflare` and `autoheal` have `"questions": []`

### Requirement: Check a folder of templates

`holo docker templates check <folder>` SHALL let an author test templates before a release. Each direct subfolder that holds a `compose.yml` or a `template.toml` is a template. holo SHALL check it by the rules for a template of a release, and SHALL log one line for each valid template and one error for each problem. It SHALL exit with 1 after an error, or when the folder has no template. It SHALL change nothing, send no request, and need no running Docker daemon.

#### Scenario: Folder of the community repository

- **GIVEN** a folder with `README.md`, `.github/`, and the valid templates `plex` and `notes`
- **WHEN** an author runs `holo docker templates check` on it
- **THEN** stderr has one line for `plex` and one for `notes`, and holo exits with 0

#### Scenario: Template for a controller

- **GIVEN** a folder with the valid template `plex` and a template `traefik` that holds `holo.ingress.controller`
- **WHEN** an author runs `holo docker templates check` on it
- **THEN** holo reports `plex` as valid, logs an error that names `traefik` and the rule, and exits with 1

### Requirement: Links in a folder of templates

`holo docker templates check` SHALL report a link to a folder with a template as a problem of that name, because the archive of a release holds only the link. It SHALL fail and name an entry of the folder that it cannot read. It SHALL ignore a link to nothing. Local template files SHALL be opened without following symbolic links, and local template and answers files SHALL be opened non-blocking as regular files bounded in size.

#### Scenario: Linked template

- **GIVEN** a folder with the valid template `notes` and a link `linked` to it
- **WHEN** an author runs `holo docker templates check` on the folder
- **THEN** holo reports `notes` as valid, logs an error that names `linked`, and exits with 1

#### Scenario: Symlinked template file inside a template directory

- **GIVEN** a template folder whose `compose.yml` or `template.toml` is a symbolic link
- **WHEN** an author runs `holo docker templates check` or `holo docker templates render`
- **THEN** holo refuses to follow the symbolic link and exits with 1

### Requirement: Check each combination of answers

For each template, `holo docker templates check` SHALL fill in every combination of `choice` and `yes-no` answers that `when` allows, with the default or else the `example` of each `text` question, and the template's name as the service name. It SHALL check each different result with Compose, as `holo docker new` does. An error SHALL name the answers. Above 256 combinations, it SHALL check the first 256 and warn that there are more.

#### Scenario: Mistake in one branch

- **GIVEN** a template `plex` that is valid for `expose=lan`, and uses the unknown name `[[ hostnme ]]` for `expose=caddy`
- **WHEN** an author runs `holo docker templates check` on its folder
- **THEN** holo logs an error that names `plex`, `expose=caddy` and the line, and exits with 1

#### Scenario: Result that Compose refuses

- **GIVEN** a template that has a wrong Compose key only when `gpu` is yes
- **WHEN** an author runs `holo docker templates check` on its folder
- **THEN** holo logs the message of Compose with `gpu=true`, and exits with 1

### Requirement: Render a local template

`holo docker templates render <template-folder>` SHALL read one template folder (`compose.yml` and `template.toml`), check it by release rules, resolve answers without prompting, and write the managed `compose.yml` to stdout. It SHALL derive the template name from the folder (resolving `.` or `..` after checking the normalized path is not a link). Output SHALL not depend on `holo env`, preferences, or stacks; holo SHALL touch nothing outside `--output`, send no request, and run no `docker`.

#### Scenario: Render to stdout with defaults

- **GIVEN** a local folder `notes` with a valid `compose.yml` and `template.toml` whose questions all have defaults, including a `text` default `[[ name ]].example.com`
- **WHEN** the user runs `holo docker templates render ./notes`
- **THEN** stdout holds the complete managed `compose.yml` starting with `# holo-template: repo=holo.local/templates template=notes version=0.0.0 service=notes sha256=<hex>`, followed by `# Managed by holo:`, `# holo-answers:` with `notes.example.com`, and the rendered Compose body
- **AND** stderr logs a note for each default used
- **AND** holo runs no `docker` command, sends no network request, leaves `holo env` and stacks unchanged, and exits with 0

#### Scenario: Current directory as folder

- **GIVEN** the current working directory is a valid template folder named `plex`
- **WHEN** the user runs `holo docker templates render . --set expose=lan`
- **THEN** holo uses `plex` as the template name and default service name, writes the rendered file to stdout, and exits with 0

#### Scenario: Invalid template folder or symbolic link

- **GIVEN** `linked` is a symbolic link to a valid template folder `notes`, or `traefik` is a template folder whose `compose.yml` contains `holo.ingress.controller`
- **WHEN** the user runs `holo docker templates render ./linked`, `holo docker templates render ./linked/`, or `holo docker templates render ./traefik`
- **THEN** holo writes nothing to stdout, logs one error naming the violated rule on stderr, and exits with 1

### Requirement: Service name and managed header when rendering

`--service <name>` SHALL set the service name for `[[ name ]]` and the header (default: template name), following `holo docker new` rules. Output SHALL match `holo docker new`'s managed format with `repo=holo.local/templates`, `version=0.0.0`, body `sha256`, `# Managed by holo:`, `# holo-answers:`, and rendered body. holo SHALL refuse files over 1 MiB or `holo.ingress.controller` in the source or rendered Compose body. Validation errors SHALL exit with 1, usage errors with 2.

#### Scenario: Custom service name

- **GIVEN** a local folder `plex` with a valid template whose `compose.yml` defines `[[ name ]]` and whose `hostname` default is `[[ name ]].${HOLO_PUBLIC_DOMAIN}`
- **WHEN** the user runs `holo docker templates render ./plex --service plex-kids --set expose=caddy`
- **THEN** stdout starts with `# holo-template: repo=holo.local/templates template=plex version=0.0.0 service=plex-kids sha256=<hex>`
- **AND** both the Compose body and `# holo-answers:` use `plex-kids` for `[[ name ]]`
- **AND** holo exits with 0

#### Scenario: Invalid service name

- **GIVEN** a valid template folder `notes`
- **WHEN** the user runs `holo docker templates render ./notes --service Bad_Name` or `holo docker templates render ./notes --service core`
- **THEN** holo writes nothing to stdout, logs one error on stderr explaining the service name rule, and exits with 1

### Requirement: Local sentinel repository is never treated as a GitHub repository

`holo.local/templates` SHALL never be treated as a GitHub template repository, even if a user adds it to `template_repos`. Any command that looks up a repository in `template_repos` SHALL reject `holo.local/templates` (case-insensitively) without sending a network request and without suggesting `holo config set template_repos`.

#### Scenario: Lookup or configure with the local sentinel

- **GIVEN** a service whose `compose.yml` was produced by `holo docker templates render`, or a user passing `--template holo.local/templates/plex`
- **WHEN** the user runs `holo docker new apps/plex --template holo.local/templates/plex` or `holo docker configure apps/plex`
- **THEN** holo fails with exit code 1, explains that `holo.local/templates` is a local template render and not a GitHub repository, does not suggest `holo config set template_repos`, and sends no network request

#### Scenario: Update skips a locally rendered service

- **GIVEN** a registered stack contains a service whose `compose.yml` records `repo=holo.local/templates`
- **WHEN** the user runs `holo update`
- **THEN** holo logs a warning that the file was not updated because `holo.local/templates` is a local template render, leaves the file unchanged, and sends no request for `holo.local/templates`

#### Scenario: Sentinel configured in template_repos sends no request

- **GIVEN** `template_repos` includes `holo.local/templates`
- **WHEN** the user runs `holo docker templates` or `holo docker new apps/plex --template plex`
- **THEN** holo rejects `holo.local/templates` as a local template render and sends no network request for it

### Requirement: Render answers from a TOML file and flags

`--answers <file>` SHALL read a UTF-8 flat TOML file of at most 256 KiB containing only top-level `<question> = <answer>` entries (strings for `text` and `choice`, booleans for `yes-no`). Repeatable `--set <question>=<answer>` SHALL follow `holo docker new --set` and override matching keys from `--answers`. Unanswered applicable questions SHALL use defaults (logged on stderr). holo SHALL skip `variable` questions without inspecting `holo env` or logging a `holo env set` note.

#### Scenario: Render with a flat Plex-style TOML answers file

- **GIVEN** a local template folder `plex` whose questions are declared in order: `expose` (`choice`: `lan`, `caddy`), `media` (`text`, example `/srv/media`), `media_read_only` (`yes-no`, default `true`), and `MEDIA_DIR` (`variable`)
- **AND** a flat answers file `smoke.toml` containing `expose = "lan"`, `media = "${SMOKE_TMP_DIR}/media"`, and `media_read_only = false`
- **WHEN** the user runs `holo docker templates render ./plex --service smoke-plex --answers smoke.toml`
- **THEN** stdout holds the rendered `lan` branch for service `smoke-plex` with `${SMOKE_TMP_DIR}/media`, `read_only: false`, `${MEDIA_DIR}` unchanged, and `# holo-answers: {"expose":"lan","media":"${SMOKE_TMP_DIR}/media","media_read_only":false}`
- **AND** stderr holds no `holo env set MEDIA_DIR` note
- **AND** holo exits with 0

#### Scenario: Command-line flags override the TOML answers file

- **GIVEN** `smoke.toml` contains `expose = "lan"` and `media_read_only = true`
- **WHEN** the user runs `holo docker templates render ./plex --answers smoke.toml --set expose=caddy --set hostname=plex.example.com`
- **THEN** stdout holds the rendered `caddy` branch with `expose` set to `caddy`, `hostname` set to `plex.example.com`, and `media_read_only` kept as `true`
- **AND** holo exits with 0

### Requirement: Invalid and missing render answers

holo SHALL fail with exit code 1 and write nothing on unreadable, oversized, or malformed `--answers`; unknown or `variable` questions (naming `holo env set <name>`); invalid types or values; duplicate `--set`; `when`-excluded answers; or missing required answers (one error naming each missing question and its choices). Malformed TOML errors SHALL emit fixed text and line number only; no error SHALL repeat an answer value, unknown key, or TOML source line.

#### Scenario: Missing required answers

- **GIVEN** `plex` has required questions `expose` (choices `lan`, `caddy`) and `port` (no default, when `expose = "lan"`)
- **WHEN** the user runs `holo docker templates render ./plex` without `--answers` or `--set`
- **THEN** holo writes nothing to stdout, logs one error naming `--set expose=<answer>` with `lan` and `caddy`, and exits with 1

#### Scenario: Invalid answer, variable, or malformed TOML in answers file

- **GIVEN** `bad.toml` sets `media_read_only = "yes"`, or sets a `variable` question `PLEX_CLAIM = "example-secret"`, or sets an unknown key `secret_token = "example-secret"`, or contains an overflowing integer `PLEX_CLAIM = 99999999999999999999999`, malformed TOML syntax, a nested `[answers]` table, or a duplicate key
- **WHEN** the user runs `holo docker templates render ./plex --answers bad.toml`
- **THEN** holo writes nothing to stdout, exits with 1, and stderr contains none of `example-secret`, `secret_token`, or `99999999999999999999999`, also with `-vv`
- **AND** for `PLEX_CLAIM = "example-secret"`, stderr tells the user to set it with `holo env set PLEX_CLAIM`
- **AND** for malformed TOML, stderr reports fixed error text with the line number

#### Scenario: Answer excluded by when condition

- **GIVEN** `smoke.toml` contains `expose = "caddy"` and `hostname = "plex.example.com"`
- **WHEN** the user runs `holo docker templates render ./plex --answers smoke.toml --set expose=lan`
- **THEN** holo writes nothing to stdout, logs the error `` `hostname` cannot be answered because its condition is false `` (without naming `--set`), and exits with 1

### Requirement: Write rendered template to a file

`--output <file>` SHALL write the rendered managed `compose.yml` atomically to `<file>`, creating missing parent directories and replacing a symbolic link at `<file>` without modifying the link's target. With `--output`, stdout SHALL be empty and stderr SHALL log a completion line. On any failure before write, holo SHALL exit with 1 and leave `<file>` and missing parent directories untouched.

#### Scenario: Write to a new output file

- **GIVEN** `<tmp>/stack/plex` does not exist yet
- **WHEN** the user runs `holo docker templates render ./plex --service smoke-plex --answers smoke.toml --output <tmp>/stack/plex/compose.yml`
- **THEN** `<tmp>/stack/plex/compose.yml` holds the exact managed `compose.yml` that stdout would have received
- **AND** stdout is empty, stderr logs the completion line naming `plex` and `<tmp>/stack/plex/compose.yml`, and holo exits with 0

#### Scenario: Replace an existing file or destination link atomically

- **GIVEN** `<tmp>/compose.yml` already exists as a regular file with older content, or as a symbolic link pointing to `<tmp>/target.yml`
- **WHEN** the user runs `holo docker templates render ./plex --answers smoke.toml --output <tmp>/compose.yml`
- **THEN** `<tmp>/compose.yml` is a regular file holding the new rendered content, `<tmp>/target.yml` is unchanged if a link existed, no temporary file remains in `<tmp>`, and holo exits with 0

#### Scenario: Failure leaves the output path untouched

- **GIVEN** `<tmp>/out/compose.yml` does not exist and `<tmp>/out` does not exist, and `<tmp>/existing.yml` holds `old`
- **WHEN** `holo docker templates render ./plex --output <tmp>/out/compose.yml` fails because a required answer is missing, or `holo docker templates render ./broken --set expose=lan --output <tmp>/existing.yml` fails during rendering because of an undefined placeholder
- **THEN** holo exits with 1, `<tmp>/out` is not created, and `<tmp>/existing.yml` still holds `old`

### Requirement: Output file cannot overwrite template inputs

holo SHALL refuse an `--output <file>` target that refers to the same underlying file (by device and inode, following symlinks on `<file>`) as the template's `compose.yml`, its `template.toml`, or the `--answers` file, and SHALL refuse an `--output` path containing a `..` component whose parent directory does not exist yet before creating directories. On refusal, holo SHALL exit with 1 and leave inputs and missing directories untouched.

#### Scenario: Refuse overwriting template source or answers file

- **GIVEN** the current directory is a valid template folder `plex` containing `compose.yml` and `template.toml`, and `smoke.toml` is an answers file (regular file or symlink `smoke.toml -> real.toml`)
- **WHEN** the user runs `holo docker templates render . --set expose=lan --output compose.yml`, `--output template.toml`, or `--answers smoke.toml --output smoke.toml` (or via a hard link to any of them)
- **THEN** holo fails with exit code 1, logs an error refusing to overwrite the input file, and leaves that file and link unchanged

#### Scenario: Refuse ambiguous parent traversal before creating directories

- **GIVEN** the current directory is a valid template folder `plex` containing `compose.yml`, and `missing` does not exist
- **WHEN** the user runs `holo docker templates render . --set expose=lan --output missing/../compose.yml`
- **THEN** holo fails with exit code 1 before creating `missing/`, and `compose.yml` stays unchanged

### Requirement: Templates cannot use extends

Raw and rendered community template `compose.yml` SHALL NOT use `extends` as a YAML mapping key or standalone YAML scalar (plain, quoted, YAML 1.2 escape-decoded, explicit `?` key, flow-collection, multiline, or anchored/aliased). Unquoted comments (without quotes on the same line) and ordinary prose or command strings where `extends` is surrounded by words SHALL stay allowed.

#### Scenario: Raw extends spellings are rejected without Docker

- **GIVEN** a template `compose.yml` that uses `extends` in any raw mapping-key or standalone-scalar spelling — including `extends:`, `extends: {file: ../../infra/caddy/compose.yml, service: caddy}`, `"extends":`, `'extends':`, `"extends"\t:`, `"ext\x65nds":`, `"ext\\\n  ends":`, tight-window incomplete escapes before a valid escape (`{'\U': 1,"\x65xtends": {file: other.yml, service: a}}`), explicit keys (`? extends`, `?\n  extends\n  :`, `{? extends: ...}`), anchor/alias keys (`x-k: &k "ext\x65nds"` or `x-k: &k |-\n  extends` with `*k :`), flow-map keys (`{"K":extends}`, `{"hello\n  # world": &k extends}`, `{"a # b": &k extends}`, `{foo#bar: &k extends}`), tab-separated sequence items (`-\textends`), or same-file `extends: base`
- **WHEN** the user lists, checks, renders, creates, configures, or updates a service from the template
- **THEN** holo rejects the template without writing it or invoking Compose

#### Scenario: Rendered extends from a placeholder is rejected without Docker

- **GIVEN** a template `compose.yml` whose placeholder (such as `[[ key ]]:`) renders to `extends:`, or uses `%TAG !e! tag:yaml.org,2002:` with `!e!binary ZXh0ZW5kcw==`
- **WHEN** the user checks, renders, creates, configures, or updates a service from the template
- **THEN** holo rejects the template without writing it or invoking Compose

#### Scenario: Unquoted comments and word-surrounded prose mentioning extends stay allowed

- **GIVEN** a template `compose.yml` that uses `# This image extends alpine`, `# Not supported here: extends`, `# No build, extends, or include is used`, `# - extends`, `restart: always # see: extends`, `DESCRIPTION: "This extends the default timeout"`, `command: ["sh", "-c", "echo extends foo"]`, or a raw control line `[% if mode == "extends" %]` without any `extends` key or standalone YAML scalar
- **WHEN** the user checks, renders, creates, configures, or updates a service from the template
- **THEN** holo does not reject it for `extends`

### Requirement: Configure built-in templates with questions

`holo docker configure [<stack>/]<name>` SHALL support built-in templates that define questions (`caddy`) without network requests or `docker` commands, refusing files whose recorded version is newer than this holo's version. It SHALL skip rewriting only when the file is unedited, its version matches the built-in template's version, and its body is unchanged.

#### Scenario: Toggle HTTP/3 on a built-in Caddy service

- **GIVEN** `infra/caddy` was created from the built-in `caddy` template with `http3 = false`
- **WHEN** the user runs `holo docker configure infra/caddy --set http3=true`
- **THEN** holo sends no network request, runs no `docker` command, rewrites `caddy/compose.yml` with `# holo-answers: {"http3":true}` and `443/udp` published without `holo.caddy.servers.protocols`, and says to run `holo docker up infra`

#### Scenario: Built-in Caddy service edited by hand

- **GIVEN** the user edited `infra/caddy/compose.yml` by hand
- **WHEN** the user runs `holo docker configure infra/caddy --set http3=true`
- **THEN** holo asks nothing, leaves the file unchanged, and fails with an error that names `compose.local.yml` and `--force`

### Requirement: Validate holo.btrfs.nocow in template checks

During `holo docker templates check`, holo SHALL validate `holo.btrfs.nocow` in map and list label forms. Each non-empty entry (unless empty or `none`) SHALL be an absolute path without `..` or NUL, and each literal path without `$` SHALL resolve across all `volumes` and `tmpfs` mounts to a writable bind under `${HOLO_DATA_DIR}/`. Invalid or shadowed entries SHALL exit 1 without echoing raw values.

#### Scenario: Valid map or list holo.btrfs.nocow passes template check

- **GIVEN** a template binds `${HOLO_DATA_DIR}/[[ name ]]/config` to `/config` and sets `holo.btrfs.nocow` as either a map key or a list item (`- holo.btrfs.nocow=/config/Library/Databases`)
- **WHEN** an author runs `holo docker templates check` on the templates folder
- **THEN** holo reports the template as valid and exits with 0

#### Scenario: Invalid, unmapped, or shadowed holo.btrfs.nocow fails template check

- **GIVEN** a template sets `holo.btrfs.nocow` to a relative path `db`, a path with `..`, `/unmounted/db`, or `/config/cache/db` shadowed by a `tmpfs` or read-only bind at `/config/cache`
- **WHEN** an author runs `holo docker templates check` on the templates folder
- **THEN** holo fails with exit code 1 naming the template, service, and line number
