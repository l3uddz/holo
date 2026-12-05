# Spec Delta

## MODIFIED Requirements

### Requirement: Command palette

The screen SHALL open a command palette with `:` while idle. It SHALL list every visible leaf command except `help` and `tui`, and every group that also runs with arguments of its own, such as `holo agent`, with its full command path and summary, plus a plugin entry.

#### Scenario: Find a command

- **WHEN** the user types in the palette
- **THEN** it shows paths that contain the typed text, and paths that hold its letters in order from the start of a word, ignoring case and spaces in the query
- **AND** in a letters-in-order match, each later letter comes later in the same word or starts a later word
- **AND** it lists the best matches first: the whole path, a whole word of the path, the start of the path, the start of a word, any part, then the characters in order
- **AND** equal matches, and all entries while the query is empty, keep the order of the CLI
- **AND** Up and Down move the selection, Enter opens the form, and Esc closes the palette

#### Scenario: Run a plugin

- **WHEN** the user enters a plugin name and optional arguments
- **THEN** the name must use only letters, digits, hyphens and underscores, cannot start with a hyphen, and cannot name a built-in command
- **AND** arguments split on whitespace

#### Scenario: Letters from the start of words

- **WHEN** the user types `dup` in the palette
- **THEN** it shows `docker up`
- **WHEN** the user types `up` in the palette
- **THEN** it does not show `run a plugin`, whose `u` is inside `run`

#### Scenario: A group with arguments of its own

- **WHEN** the user types `agent` in the palette
- **THEN** it shows both `agent`, whose form has the topics, and `agent init`
