## MODIFIED Requirements

### Requirement: Action output

The screen SHALL capture output only for agent, agent init, completions, config, stack, env (list, unset, path), Docker (up, down, config, ls, ps, restart, enable, disable, new --image, templates), backup (ls, show, rm, verify, schedule show), plugin (ls, add, rm), system (btrfs status, doctor), update --check. It SHALL show the last 2,000 lines of merged output in order and the final exit or interrupt status, keeping stored `holo env` values and resolved Compose configuration out of the pane.

#### Scenario: Output from a new action

- **WHEN** an action starts in the output pane
- **THEN** the pane clears and shows the new command
- **AND** the screen keeps the first 8 KiB of the latest text on each line, then removes control sequences
- **AND** a carriage return starts the latest text, except when it is part of a line ending
- **AND** End resumes following the latest output

#### Scenario: Compose validation diagnostics

- **WHEN** the user runs validation from the screen and `compose.yml` has an error
- **THEN** the pane shows Compose's message under the validation step and keeps resolved configuration out of the output

#### Scenario: Read-only status and agent commands stay in the output pane

- **WHEN** the user runs `system btrfs status`, `system doctor`, `backup schedule show`, `backup show`, `agent`, `agent init`, `completions`, `docker ps`, `docker templates check`, or `docker restart` from the command palette
- **THEN** the screen runs the command in the Output pane without leaving the alternate screen
- **AND** no stored `holo env` value appears in the output

### Requirement: Argument forms

The screen SHALL show a command's usage, editable fields, focused help, and a preview. It SHALL omit hidden arguments, help and version actions, the env set value, `--set`, and override edit arguments. The usage line SHALL leave out the arguments that the form omits. The `docker override` form SHALL describe itself as `Edit compose.local.yml in your editor, then validate the stack`.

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

#### Scenario: Answers stay out of the form

- **WHEN** the user opens the form of `docker new` or `docker configure`
- **THEN** the form has no field for `--set`, and the questions appear in the terminal

## ADDED Requirements

### Requirement: Template questions from the screen

The screen SHALL run `docker new` with `--template`, and `docker configure`, with direct terminal access, so holo can ask the questions of a template.

#### Scenario: New service from a template

- **WHEN** the user runs `docker new` from the command palette with `media/plex` and the template `plex`
- **THEN** the command runs in the terminal and asks the questions
- **AND** the screen waits for Enter before it returns and refreshes
