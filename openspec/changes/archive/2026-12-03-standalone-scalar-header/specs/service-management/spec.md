## MODIFIED Requirements

### Requirement: Files the flags cannot edit

An edit flag SHALL refuse a file it cannot edit line by line, and write nothing. It edits only a block map of one-line entries under `labels` or `environment`, without links, tabs in indentation, document markers, a byte order mark, an indented top level, multi-line quotes, `|+` or `>+` scalars, merge keys, anchors, aliases, tags, or escapes it can't read around the service. The error SHALL name the file, a line number, and the reason, never the line's text, and SHALL point to the editor form.

#### Scenario: Labels as a list

- **GIVEN** `compose.local.yml` lists the labels of `web` as `- a=1`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and says to run `holo docker override <stack>/web`, and the file is unchanged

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

- **GIVEN** `web/compose.local.yml`, or the directory `web`, is a symbolic link
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the link and says to use `holo docker override <stack>/web`, and writes nothing

#### Scenario: Several documents

- **GIVEN** `compose.local.yml` holds a `---` line
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar that keeps its trailing lines

- **GIVEN** another service in `compose.local.yml` holds `command: |+`, or `TEXT: !!str |+` under its `environment`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar without a line end at the end of the file

- **GIVEN** `compose.local.yml` ends with `TOKEN: |` and the indented line `demo`, with no line end after it
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and the last line, never shows `demo`, and the file is unchanged

#### Scenario: Comment left under a block scalar

- **GIVEN** the service `web` holds `command: |-`, then `labels:` with a comment deeper than `command` and the one label `a`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails with an error that names the file and the comment's line, never shows the comment, and the file is unchanged

#### Scenario: Quoted value over several lines

- **GIVEN** `compose.local.yml` holds `TEXT: 'first` under `environment`, and the quote closes on the next line, `    #second'`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo fails with an error that names the file and the line of `TEXT`, never shows the value, and the file is unchanged

#### Scenario: Byte order mark or indented top level

- **GIVEN** `compose.local.yml` starts with a UTF-8 byte order mark, or its `services:` key is indented, and it sets the label `a` for `web`
- **WHEN** the user runs `holo docker override web --unset-label a`
- **THEN** holo fails the same way, and the file is unchanged

#### Scenario: Scalar after a block scalar in a list item

- **GIVEN** another service in `compose.local.yml` holds a list item `- command: |-`, then the item's `environment` with `TOKEN: |` and the indented line `demo` at the end of the file, with no line end after it
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and the last line, never shows `demo`, and the file is unchanged

#### Scenario: Block scalar header on its own line

- **GIVEN** another service in `compose.local.yml` holds `TOKEN:`, then `|` alone on the next line, then the line `demo` at the column of the `|`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** holo fails with an error that names the file and the line of the `|`, never shows `demo`, and the file is unchanged
