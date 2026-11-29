## MODIFIED Requirements

### Requirement: Service names on the command line

`enable`, `disable`, and `override` SHALL accept a service name or a `group/name` id. A name that matches services in both groups SHALL be an error that lists the matching ids. An unknown service SHALL be an error that points to `holo docker ls`.

#### Scenario: Ambiguous name

- **GIVEN** the services `core/web` and `app/web` exist
- **WHEN** the user runs `holo docker enable web`
- **THEN** holo fails with an error that `web` is ambiguous and lists `core/web, app/web`

#### Scenario: Unknown service for an override

- **WHEN** the user runs `holo docker override nosuch --label a=b`
- **THEN** holo fails with an error that points to `holo docker ls`, and writes no file

## ADDED Requirements

### Requirement: Edit a local override in an editor

`holo docker override <service>` without edit flags SHALL open the service's `compose.local.yml` in the editor that `VISUAL` names, else `EDITOR`, else `vi`. holo SHALL run the editor through `sh`, so the variable may hold options, and SHALL wait for it to exit. A `compose.local.yml` that exists but is not a regular file or a link to one SHALL be an error, and holo SHALL open no editor.

#### Scenario: Editor from the environment

- **GIVEN** `VISUAL` is unset and `EDITOR` is `nano -w`
- **WHEN** the user runs `holo docker override web`
- **THEN** holo runs `nano -w` with the path of `app/web/compose.local.yml`, and waits for it

#### Scenario: Directory in place of the file

- **GIVEN** `app/web/compose.local.yml` is a directory
- **WHEN** the user runs `holo docker override web`
- **THEN** holo fails with an error that names the path, and opens no editor

### Requirement: Skeleton of a new local override

When `compose.local.yml` is missing, the editor form SHALL first create it with comments that explain the file, a `services:` key, and the service's name as a key under it, so the file is valid Compose as created. When the editor exits and the file still holds exactly that skeleton, holo SHALL remove it and SHALL log that it made no change.

#### Scenario: New override

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web`, adds a label in the editor and saves
- **THEN** `app/web/compose.local.yml` holds the skeleton and the new label

#### Scenario: Editor closed without changes

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web` and quits the editor without saving
- **THEN** holo removes `app/web/compose.local.yml`, logs that nothing changed, runs no `docker` command, and exits with code 0

### Requirement: Check after an editor session

After the editor exits with code 0 and the file changed, holo SHALL validate the stack as `holo docker config` does. When validation fails, holo SHALL keep the edited file, exit with a non-zero code, and say to run `holo docker override <service>` again to fix it. When the editor exits with a non-zero code, holo SHALL keep any edit, remove an unchanged skeleton it created, skip validation, and fail.

#### Scenario: Invalid edit

- **GIVEN** the user saves a `compose.local.yml` that Compose rejects
- **WHEN** the editor exits
- **THEN** holo keeps the file, prints Compose's error, says to run `holo docker override web` again, and exits with a non-zero code

#### Scenario: Valid edit

- **WHEN** the user saves a valid change and the editor exits
- **THEN** holo logs `configuration is valid` and says to run `holo docker up` to apply it

#### Scenario: Editor fails

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the editor exits with code 1 without saving
- **THEN** holo removes the skeleton, runs no `docker` command, and fails with an error that the editor failed

### Requirement: Set and remove labels and variables

`--label KEY=VALUE` and `--env KEY=VALUE` SHALL set a label or an environment variable under the service in `compose.local.yml`, creating the file when it is missing. `--unset-label KEY` and `--unset-env KEY` SHALL remove that entry. Each flag MAY repeat. With any of them, holo SHALL open no editor.

#### Scenario: First label

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web --label holo.ingress=private`
- **THEN** `app/web/compose.local.yml` sets the label `holo.ingress` to `private` for the service `web`
- **AND** `holo docker config` includes it after `app/web/compose.yml`

#### Scenario: Override value wins

- **GIVEN** `app/web/compose.yml` sets the label `dockflare.enable` to `false`
- **WHEN** the user runs `holo docker override web --label dockflare.enable=true`
- **THEN** the deployed service has the label `dockflare.enable` set to `true`

#### Scenario: Several flags

- **WHEN** the user runs `holo docker override web --label a=1 --env TZ=UTC --unset-label b`
- **THEN** holo sets the label `a` and the variable `TZ`, removes the label `b`, and writes the file once

### Requirement: Scope of an unset

`--unset-label` and `--unset-env` SHALL remove only the entry in `compose.local.yml`. A label or variable that the service's `compose.yml` sets SHALL stay. When the key is not in `compose.local.yml`, holo SHALL log that it is not set there and change nothing for it. When a removal leaves `labels` or `environment` empty, holo SHALL remove that key too.

#### Scenario: Key from compose.yml

- **GIVEN** `app/web/compose.yml` sets the label `holo.ingress` and `compose.local.yml` does not
- **WHEN** the user runs `holo docker override web --unset-label holo.ingress`
- **THEN** holo logs that `holo.ingress` is not set in `compose.local.yml`, writes no file, and exits with code 0
- **AND** the deployed service keeps the label from `compose.yml`

#### Scenario: Last label removed

- **GIVEN** `compose.local.yml` sets only the label `a` under `labels`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** the file no longer holds the `labels` key

### Requirement: Keys and values of an override

A label key SHALL start with a letter or digit and hold only letters, digits, `.`, `-`, `_`, and `/`. A variable name SHALL match `[A-Za-z_][A-Za-z0-9_]*`. A key given twice in one command SHALL be an error. holo SHALL write each value as a double-quoted YAML string with the exact text given, so Compose still interpolates `${NAME}` in it. On any of these errors holo SHALL write no file.

#### Scenario: Invalid variable name

- **WHEN** the user runs `holo docker override web --env 1TZ=UTC`
- **THEN** holo fails with an error that names `1TZ`, and writes no file

#### Scenario: Value with quotes

- **WHEN** the user runs `holo docker override web --label 'note=say "hi"'`
- **THEN** the deployed service has the label `note` set to `say "hi"`

#### Scenario: Same key twice

- **WHEN** the user runs `holo docker override web --label a=1 --unset-label a`
- **THEN** holo fails with an error that `a` is given more than once, and writes no file

### Requirement: Keep the rest of an override file

An edit flag SHALL change only the lines of the entries it sets or removes, and the `labels:` or `environment:` line it adds or removes. Every other line SHALL stay byte for byte, comments included. A new entry SHALL go after the last entry of its map. A new map SHALL go at the end of the service's block.

#### Scenario: Comments survive

- **GIVEN** `compose.local.yml` holds comments and the label `a`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the file holds the same comments, the label `a` on its own line as before, and the label `b` after it

### Requirement: Files the flags cannot edit

An edit flag SHALL refuse a `compose.local.yml` that holo cannot edit line by line, and SHALL then write nothing. That includes a link or another file that isn't regular, several YAML documents, tabs in the indentation, and a `labels` or `environment` of the service in a form other than a block map of one-line entries, such as a list, a flow map, a tag, or a repeated key. The error SHALL name the file and the reason, and say to edit it with `holo docker override <service>`.

#### Scenario: Labels as a list

- **GIVEN** `compose.local.yml` lists the labels of `web` as `- a=1`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and says to run `holo docker override web`, and the file is unchanged

#### Scenario: Reset tag

- **GIVEN** `compose.local.yml` sets `labels: !reset {}` for `web`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

### Requirement: Check after an edit flag

After an edit flag writes the file, holo SHALL validate the stack as `holo docker config` does. When validation fails, holo SHALL restore the file it changed, or remove the file it created, then generate the stack's Compose files again so they match, and fail. The error SHALL say that the stack's configuration is invalid and that holo left `compose.local.yml` as it was. When nothing changed, holo SHALL write no file and run no `docker` command.

#### Scenario: Validation fails

- **GIVEN** `app/web` has no `compose.local.yml`, and `docker compose config` fails for the stack
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo removes `app/web/compose.local.yml`, and `compose.auto.yml` again includes `app/web/compose.yml` alone
- **AND** holo exits with a non-zero code and says that it left `compose.local.yml` as it was

#### Scenario: Different Compose service name

- **GIVEN** `app/media/compose.yml` defines the Compose service `plex`, and no service `media`
- **WHEN** the user runs `holo docker override media --label a=1`
- **THEN** validation fails, holo removes the file it created, and its error says to edit the file with `holo docker override media` when `compose.yml` names its service differently

#### Scenario: Value already set

- **GIVEN** `compose.local.yml` already sets the label `a` to `1`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo logs that nothing changed, writes no file, and runs no `docker` command

### Requirement: Override file attributes

When an edit flag or a rollback rewrites an existing `compose.local.yml`, holo SHALL keep its owner, group, mode, and access ACL, and SHALL replace it in one step, so a reader never sees a partly written file. A file holo creates SHALL belong to the user who runs holo, with the mode that the user's umask gives.

#### Scenario: Private file

- **GIVEN** `compose.local.yml` has mode `0600`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the file still has mode `0600`

### Requirement: Override values stay out of logs

holo SHALL never log, print, or put in an error the value of a label or variable given to `override`, at any log level. Log lines SHALL name the key and the service id, such as `set label holo.ingress of app/web`. holo SHALL never print the file's contents or `docker compose config` output.

#### Scenario: Verbose run

- **WHEN** the user runs `holo -vv docker override web --env API_KEY=example-value`
- **THEN** stderr names `API_KEY` and holds no `example-value`

### Requirement: Disabled service override

holo SHALL allow an override of a disabled service. Because Compose then does not load the file, holo SHALL warn that the override is checked only once the service is enabled, and SHALL still validate the stack.

#### Scenario: Disabled service

- **GIVEN** `app/web` is disabled
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo writes the file, warns that `app/web` is disabled and its override is checked once it is enabled, and validates the stack
