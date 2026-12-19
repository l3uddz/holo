# Spec Delta

## MODIFIED Requirements

### Requirement: A template is one file

A template SHALL have no raw `include:` line; rendered `compose.yml` SHALL be one document with no BOM or bare CR/NEL/LS/PS, each column-0 line blank, `#`, standalone leading `---`/trailing `...` (spaces/tabs/`#`), or a plain/simply quoted key + `:` not `include`/`<<` (no `&`,`!`,`*`,`%`,`?`,`-`, flow, indented roots, `\` escapes). Nested `include` stays allowed. Compose checks SHALL read no `.env`/`COMPOSE_ENV_FILES`, fetch nothing, and keep only file and line on env errors.

#### Scenario: File from a URL

- **GIVEN** a template whose service has `extends` with the `file` `https://example.com/app.git`
- **WHEN** an author runs `holo docker templates check` on its folder
- **THEN** holo sends no request, logs the message of Compose, and exits with 1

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
- **WHEN** the user checks or creates a service from it
- **THEN** stderr discloses the host file secret, `volumes_from`, and the `container:` namespace sharing
