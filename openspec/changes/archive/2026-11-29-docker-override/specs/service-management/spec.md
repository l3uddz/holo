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

`holo docker override <service>` without edit flags SHALL open the service's `compose.local.yml` in the editor that `VISUAL` names, else `EDITOR`, else `vi`, skipping an empty variable. holo SHALL run the variable's value as shell text through `sh`, with the file's path as its argument, so it may hold options. holo SHALL wait for the editor to exit.

#### Scenario: Editor from the environment

- **GIVEN** `VISUAL` is unset and `EDITOR` is `nano -w`
- **WHEN** the user runs `holo docker override web`
- **THEN** holo runs `nano -w` with the path of `app/web/compose.local.yml`, and waits for it

#### Scenario: Directory in place of the file

- **GIVEN** `app/web/compose.local.yml` is a directory
- **WHEN** the user runs `holo docker override web`
- **THEN** holo fails with an error that names the path, and opens no editor

### Requirement: Skeleton of a new local override

When `compose.local.yml` is missing, the editor form SHALL first create it with comments that explain the file, a `services:` key, and the service's name as a key under it, so the file is valid Compose as created. holo SHALL remove that skeleton after the editor exits only when it is still the same file with the same bytes. holo SHALL then log that it made no change.

#### Scenario: New override

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web`, adds a label in the editor and saves
- **THEN** `app/web/compose.local.yml` holds the skeleton and the new label

#### Scenario: Editor closed without changes

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the user runs `holo docker override web` and quits the editor without saving
- **THEN** holo removes `app/web/compose.local.yml`, logs that nothing changed, runs no `docker` command, and exits with code 0

### Requirement: Check after an editor session

After the editor exits with code 0, holo SHALL look at the path again. New bytes, in a regular file or a link to one, SHALL be validated as `holo docker config` does, and a removed file SHALL be validated as a stack without the override. Unchanged bytes need no check. Another file type, or a link to a missing file, SHALL be an error without validation. When validation fails, holo SHALL keep the file, fail, and say to run `holo docker override` again.

#### Scenario: Invalid edit

- **GIVEN** the user saves a `compose.local.yml` that Compose rejects
- **WHEN** the editor exits
- **THEN** holo keeps the file, prints Compose's error, says to run `holo docker override app/web` again, and exits with a non-zero code

#### Scenario: Valid edit

- **WHEN** the user saves a valid change and the editor exits
- **THEN** holo logs `configuration is valid` and says to run `holo docker up` to apply it

#### Scenario: Editor saves through a rename

- **GIVEN** `app/web/compose.local.yml` exists
- **WHEN** the editor saves by writing a new file and renaming it over the old one
- **THEN** holo reads the new file and validates the stack

#### Scenario: Editor retargets a linked directory

- **GIVEN** `app/web` is a link to a directory without `compose.local.yml`
- **WHEN** the editor points the link at another directory, whose `compose.local.yml` Compose rejects
- **THEN** holo removes the skeleton it created in the first directory, validates the file the path now leads to, and fails

#### Scenario: Link to a missing file

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the editor replaces the skeleton with a link to a missing file
- **THEN** holo fails with an error that the path is a link to a missing file, and runs no `docker` command

### Requirement: Editor that fails

When the editor, or the shell that starts it, exits with a non-zero code, holo SHALL keep any edit, remove an unchanged skeleton that this command created, skip validation, and fail with an error that names the editor variable it used, but not its value.

#### Scenario: Editor fails

- **GIVEN** `app/web` has no `compose.local.yml`
- **WHEN** the editor exits with code 1 without saving
- **THEN** holo removes the skeleton, runs no `docker` command, and fails with an error that the editor from `EDITOR` failed

### Requirement: Set and remove labels and variables

`--label KEY=VALUE` and `--env KEY=VALUE` SHALL set a label or an environment variable under the service in `compose.local.yml`, creating the file when it is missing. `--unset-label KEY` and `--unset-env KEY` SHALL remove that entry. Each flag MAY repeat. With any of them, holo SHALL open no editor. The flags SHALL write under the Compose service whose name is the service directory's name.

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

A label key SHALL start with a letter or digit and hold only letters, digits, `.`, `-`, `_`, and `/`. A variable name SHALL match `[A-Za-z_][A-Za-z0-9_]*`. A key given twice SHALL be an error. holo SHALL write each key and value as a double-quoted YAML string with the exact text given, so Compose still interpolates `${NAME}`. On any of these errors holo SHALL write no file.

#### Scenario: Invalid variable name

- **WHEN** the user runs `holo docker override web --env 1TZ=UTC`
- **THEN** holo fails with an error that names `1TZ`, and writes no file

#### Scenario: Argument without a key

- **WHEN** the user runs `holo docker override web --env example-value`
- **THEN** holo fails with an error that `--env` needs `KEY=VALUE`, stderr holds no `example-value`, and holo writes no file

### Requirement: Arguments that may hold a value

An error about an argument of `override` SHALL never show an argument that may hold a value: one without `=` or starting with `-`, the argument of an unset, or an argument after the service. It SHALL name the flag instead. Such an error SHALL come before holo selects a stack or reads any of its files.

#### Scenario: Unset of an assignment

- **WHEN** the user runs `holo docker override web --unset-env A=example-value`
- **THEN** holo fails with an error that an argument of `--unset-env` is not a valid variable name, and stderr holds no `example-value`

#### Scenario: Value that looks like a flag

- **WHEN** the user runs `holo docker override web --env --example-value`
- **THEN** holo fails with an error that `--env` needs `KEY=VALUE`, and stderr holds no `example-value`

#### Scenario: Stray argument

- **WHEN** the user runs `holo docker override web --env A=1 example-value`
- **THEN** holo fails with an error that the command takes one service, and stderr holds no `example-value`

#### Scenario: Flag-shaped assignment

- **WHEN** the user runs `holo docker override web --env --example-value=abc`
- **THEN** holo fails with an error that `--env` needs `KEY=VALUE`, not a flag, and stderr holds no `example-value`

#### Scenario: Unset given twice

- **WHEN** the user runs `holo docker override web --unset-env A_B --unset-env A_B`
- **THEN** holo fails with an error that `--unset-env` names the same key more than once, without naming the key

#### Scenario: Before the stack

- **WHEN** the user runs `holo docker --dir missing override web junk`
- **THEN** holo fails with the error about the stray argument, not about the missing directory

#### Scenario: Numeric label key

- **WHEN** the user runs `holo docker override web --label 001=x`
- **THEN** the file sets the label `"001"`, and Compose reads its key as a string

#### Scenario: Value with quotes

- **WHEN** the user runs `holo docker override web --label 'note=say "hi"'`
- **THEN** the deployed service has the label `note` set to `say "hi"`

#### Scenario: Same key twice

- **WHEN** the user runs `holo docker override web --label a=1 --unset-label a`
- **THEN** holo fails with an error that `a` is given more than once, and writes no file

### Requirement: Keep the rest of an override file

An edit flag SHALL change only the lines of the entries it sets or removes, and the `labels:` or `environment:` line it adds or removes. Every other line SHALL stay byte for byte, comments included, and a comment after a replaced value SHALL stay. A new line SHALL use the file's line end, and SHALL go after the last line of its block, including a deeper line that looks like a comment.

#### Scenario: Comments survive

- **GIVEN** `compose.local.yml` holds comments and the label `a`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the file holds the same comments, the label `a` on its own line as before, and the label `b` after it

#### Scenario: Comment on a replaced entry

- **GIVEN** `compose.local.yml` holds the line `      a: "1" # why`
- **WHEN** the user runs `holo docker override web --label a=2`
- **THEN** that line becomes `      "a": "2" # why`

#### Scenario: Block scalar with a line like a comment

- **GIVEN** the service `web` ends with `command: |`, whose last line is `      # still the command`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the `labels:` key goes after that line, and the command keeps it

#### Scenario: CRLF line ends

- **GIVEN** `compose.local.yml` ends its lines with CRLF
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the new line ends with CRLF too

### Requirement: Files the flags cannot edit

An edit flag SHALL refuse a file it cannot edit line by line, and write nothing. It edits only a block map of one-line entries under `labels` or `environment`, without links, tabs in indentation, document markers, `|+` or `>+` scalars, merge keys, anchors, aliases, tags, or escapes it can't read around the service. The error SHALL name the file, a line number, and the reason, never the line's text, and SHALL point to the editor form.

#### Scenario: Labels as a list

- **GIVEN** `compose.local.yml` lists the labels of `web` as `- a=1`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and says to run `holo docker override app/web`, and the file is unchanged

#### Scenario: Reset tag

- **GIVEN** `compose.local.yml` sets `labels: !reset {}` for `web`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Inherited labels

- **GIVEN** the service `web` in `compose.local.yml` holds `<<: *defaults`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Repeated key

- **GIVEN** `compose.local.yml` sets the label `a` twice for `web`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Linked file or directory

- **GIVEN** `app/web/compose.local.yml`, or the directory `app/web`, is a symbolic link
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the link and says to use `holo docker override app/web`, and writes nothing

#### Scenario: Several documents

- **GIVEN** `compose.local.yml` holds a `---` line
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar that keeps its trailing lines

- **GIVEN** another service in `compose.local.yml` holds `command: |+`, or `TEXT: !!str |+` under its `environment`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

### Requirement: Check after an edit flag

After an edit flag writes the file, holo SHALL validate the stack as `holo docker config` does. When validation fails, holo SHALL restore the file it changed, or remove the file it created, while the file is still what holo wrote. Then it SHALL validate the stack again in the same way, so the generated `compose.auto*.yml` match the file as it is, and fail.

#### Scenario: The change breaks the stack

- **GIVEN** `app/web` has no `compose.local.yml`, and Compose rejects the stack only with the new label
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo removes `app/web/compose.local.yml`, logs that it checks the stack again without the change, and fails with an error that the change makes the stack's configuration invalid
- **AND** the generated files are the ones `holo docker config` writes for the stack without the change

#### Scenario: Validation fails with tunnel routes

- **GIVEN** the stack has tunnel routes, and only the check of the edit fails
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and `compose.auto.ingress.yml` again holds the stack's routes

#### Scenario: The stack fails without the change too

- **GIVEN** Compose rejects the stack with or without the change
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and fails with an error that the stack's configuration is invalid also without the change, which says to run `holo docker config` to see why
- **AND** the generated files are the ones that a failed `holo docker config` leaves, so `compose.auto.ingress.yml` may be missing

### Requirement: Edit that changes nothing

When the edit flags leave the file's bytes as they are, holo SHALL log that nothing changed, write no file, and run no `docker` command. An entry counts as set only when its value is a quoted string with the same text. A plain or empty value SHALL be rewritten as a quoted string, because Compose may read it as another type.

#### Scenario: Value already set

- **GIVEN** `compose.local.yml` already sets the label `a` to `"1"`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo logs that nothing changed, writes no file, and runs no `docker` command

#### Scenario: Plain value

- **GIVEN** `compose.local.yml` sets the variable `A` to the plain value `001`, which Compose reads as the number 1
- **WHEN** the user runs `holo docker override web --env A=001`
- **THEN** holo writes `"A": "001"` and validates the stack

### Requirement: Rollback that cannot finish

When the file changed again after holo wrote it, holo SHALL leave it alone, still validate the stack again, and fail with an error that it could not restore the file, which says to run `holo docker config` once it is fixed.

#### Scenario: File changed during validation

- **GIVEN** another program rewrites `compose.local.yml` while holo validates the stack, and validation fails
- **WHEN** holo rolls back
- **THEN** holo keeps the other program's file, and fails with an error that names `compose.local.yml`

### Requirement: Hints that name the service

Every hint of `override` SHALL name the service by its `group/name` id, with the stack option the user gave (`--stack <name>` or `--dir <path>`, quoted for the shell when needed), so the user can copy the command. When only the change breaks the stack, the hint SHALL also say that the flags write under the service of the directory's name, and that a `compose.yml` that names its service differently needs the editor form.

#### Scenario: Different Compose service name

- **GIVEN** `app/media/compose.yml` defines the Compose service `plex`, and no service `media`
- **WHEN** the user runs `holo docker --stack home override media --label a=1`
- **THEN** validation fails, holo removes the file it created, and its error says to run `holo docker --stack home override app/media` when `compose.yml` names its service differently

### Requirement: Override file writes

holo SHALL write `compose.local.yml`, the editor's skeleton included, as a whole, so a reader never sees a partly written file, and SHALL refuse contents larger than 1 MiB. A file holo creates SHALL never replace a file that appeared meanwhile, and SHALL get the user's umask. When holo rewrites an existing file, it SHALL keep its owner, group, mode, and access ACL. A save that holo displaces SHALL be kept.

#### Scenario: Private file

- **GIVEN** `compose.local.yml` has mode `0600`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the file still has mode `0600`

### Requirement: Override values stay out of logs

holo SHALL never log, print, or put in an error the value of a label or variable given to `override`, at any log level. Its log lines SHALL name the key and the service id, such as `set label holo.ingress of app/web`. holo SHALL never print the file's contents or `docker compose config` output. Compose's own error messages SHALL pass through on stderr, as `holo docker config` passes them.

#### Scenario: Verbose run

- **WHEN** the user runs `holo -vv docker override web --env API_KEY=example-value`
- **THEN** stderr names `API_KEY` and holds no `example-value`

### Requirement: Disabled service override

holo SHALL allow an override of a disabled service. Because Compose then does not load the file, holo SHALL warn that the override is checked only once the service is enabled, and SHALL still validate the stack.

#### Scenario: Disabled service

- **GIVEN** `app/web` is disabled
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo writes the file, warns that `app/web` is disabled and its override is checked once it is enabled, and validates the stack
