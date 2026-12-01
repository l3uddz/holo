## MODIFIED Requirements

### Requirement: Command palette

The screen SHALL open a command palette with `:` while idle. It SHALL list every visible leaf command except `help` and `tui`, with its full command path and summary, plus a plugin entry.

#### Scenario: Find a command

- **WHEN** the user types in the palette
- **THEN** it shows paths that contain those characters in order, ignoring case
- **AND** it lists the best matches first: the whole path, a whole word of the path, the start of the path, the start of a word, any part, then the characters in order
- **AND** equal matches, and all entries while the query is empty, keep the order of the CLI
- **AND** Up and Down move the selection, Enter opens the form, and Esc closes the palette

#### Scenario: Run a plugin

- **WHEN** the user enters a plugin name and optional arguments
- **THEN** the name must use only letters, digits, hyphens and underscores, cannot start with a hyphen, and cannot name a built-in command
- **AND** arguments split on whitespace

### Requirement: Argument forms

The screen SHALL show a command's usage, editable fields, focused help, and a preview. It SHALL omit hidden arguments, help and version actions, the env set value, and override edit arguments. The usage line SHALL leave out the arguments that the form omits. The `docker override` form SHALL describe itself as `Edit compose.local.yml in your editor, then validate the stack`.

#### Scenario: Edit arguments

- **WHEN** the user opens a form
- **THEN** positionals appear first, and the global verbosity and quiet counters appear last
- **AND** empty fields show their defaults, if any, while required empty fields block submission
- **AND** Up, Down, Tab and Shift-Tab move focus, Space flips a toggle, Left and Right change a choice or counter, and Ctrl-U clears text

#### Scenario: Fill from selection

- **WHEN** the user opens a form that targets the selected stack or the focused service directory
- **THEN** the form fills the stack name, stack name followed by a slash for a new service, or the qualified service address, as applicable
- **AND** backup and restore open without a prefilled target

#### Scenario: Submit arguments

- **WHEN** the user submits a complete form
- **THEN** the screen passes argument words directly to holo, with options before positionals
- **AND** text for a single value stays in one word, repeated values split on whitespace, and a hyphen-leading positional places `--` before the positionals

#### Scenario: Usage without the omitted value

- **WHEN** the user opens the `env set` form
- **THEN** the usage line names `<NAME>` and does not name `VALUE`
