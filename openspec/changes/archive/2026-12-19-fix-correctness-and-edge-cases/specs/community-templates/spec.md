# Spec Delta

## MODIFIED Requirements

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
