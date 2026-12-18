## ADDED Requirements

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
