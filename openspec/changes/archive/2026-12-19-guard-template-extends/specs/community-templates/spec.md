## ADDED Requirements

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

## MODIFIED Requirements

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
