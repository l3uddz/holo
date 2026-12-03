## MODIFIED Requirements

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

#### Scenario: Block scalar that ends with a line of spaces

- **GIVEN** the service `web` ends with `command: |`, whose last line holds only spaces, more than the command's other lines
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the `labels:` key goes after that line, and the command keeps it

### Requirement: Files the flags cannot edit

An edit flag SHALL refuse a file it cannot edit line by line, and write nothing. It edits only a block map of one-line entries under `labels` or `environment`, without links, tabs in indentation, document markers, `|+` or `>+` scalars, merge keys, anchors, aliases, tags, or escapes it can't read around the service. The error SHALL name the file, a line number, and the reason, never the line's text, and SHALL point to the editor form.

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
