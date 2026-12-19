## ADDED Requirements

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

## MODIFIED Requirements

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
