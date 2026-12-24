# terminal-ui Specification

## Purpose

Give operators one terminal screen to see registered stacks and their services and run common holo commands.

## Requirements

### Requirement: Terminal session

`holo tui` SHALL require both stdin and stdout to be terminals. It SHALL restore the terminal when the screen closes.

#### Scenario: Piped input or output

- **WHEN** stdin or stdout is not a terminal
- **THEN** `holo tui` exits with code 1 and one error line before touching the terminal or running Docker

#### Scenario: Small terminal

- **WHEN** the window is narrower than 60 columns or shorter than 16 rows
- **THEN** the screen shows only `Terminal too small (need 60x16)`
- **AND** the user can quit or interrupt an action from the main screen
- **AND** Esc or Ctrl-C can dismiss a hidden dialog
- **AND** the user cannot confirm a hidden prompt

### Requirement: Stack and service overview

The screen SHALL list registered stacks in the order of `holo docker ls`. It SHALL show the selected stack's path and service rows in name order. The overview SHALL read existing files without changing them. An unmarked empty stack directory SHALL be shown as a stack issue. The route column SHALL use the holo labels when the holo hostname is set. Otherwise, it SHALL show a `tunnel` route when `dockflare.enable` is `true` and the Dockflare hostname is set.

#### Scenario: File and container facts

- **WHEN** a stack has a service directory, a managed template, and a Compose helper with a container
- **THEN** the service row shows whether it is enabled, whether it has `compose.local.yml`, and its template version, update, or edited state
- **AND** the helper has a dim row without an enabled value
- **AND** the route shows its kind and hostname only when the hostname is present

#### Scenario: Dockflare tunnel route

- **WHEN** a container has no holo ingress hostname and `dockflare.enable` is `true` with a non-empty `dockflare.hostname`
- **THEN** its route shows `tunnel` and the Dockflare hostname

#### Scenario: Holo route takes priority

- **WHEN** a container has a non-empty `holo.ingress.hostname` and also has enabled Dockflare route labels
- **THEN** its route shows the kind and hostname from the holo labels

#### Scenario: Missing or disabled Dockflare route

- **WHEN** a container has no holo ingress hostname
- **AND** `dockflare.enable` is absent or has a value other than `true`, or `dockflare.hostname` is empty
- **THEN** the Dockflare labels give it no route

#### Scenario: Disabled or missing stack

- **WHEN** a stack is disabled, missing, or unreadable
- **THEN** the stack is listed and the screen shows its state
- **AND** a disabled stack is dim

#### Scenario: Unmarked empty stack directory

- **GIVEN** a registered stack directory is empty with no services, no base `compose.yml`, and no `.holo-stack` marker (such as an unmounted directory)
- **WHEN** the TUI loads the stack overview
- **THEN** the stack is shown with an issue state rather than appearing as a healthy empty stack

#### Scenario: Several containers

- **WHEN** a Compose service has several containers
- **THEN** its row shows the worst state and the container count
- **AND** each stack shows its running and total container counts, or `–` when it has no containers

### Requirement: Refresh

The screen SHALL reload configuration and refresh every three seconds, on `r`, or when an action ends, using one host-wide `docker ps -a --filter label=holo.managed=true`. While a terminal command runs, at most one refresh SHALL wait. When the TUI exits or restarts, holo SHALL stop and reap any running background `docker ps`, local or remote `restic`, or `systemctl` probe subprocess.

#### Scenario: Docker unavailable

- **WHEN** Docker fails
- **THEN** the screen still lists facts from files, shows `unknown` for container state and `?` for each stack's container count, and shows `docker unavailable` in the header

#### Scenario: Configuration unavailable

- **WHEN** configuration fails to load during a refresh
- **THEN** the screen keeps the last view and shows the error in the header

#### Scenario: Safe container fields

- **WHEN** a refresh queries Docker
- **THEN** it requests only the stack and Compose service labels, state, status, the holo ingress kind and hostname, and the `dockflare.enable` and `dockflare.hostname` labels
- **AND** it matches the stack label to the registered directory name and ignores containers outside those directories

#### Scenario: Long command in the terminal

- **GIVEN** the user started `holo backup create` from the screen, and the terminal waits for Enter
- **WHEN** a minute passes
- **THEN** no more than two refreshes have run since the command started

#### Scenario: TUI exits while a background probe is running

- **GIVEN** a background `docker ps` or `restic snapshots` probe is still running
- **WHEN** the user quits `holo tui` or restarts after an update
- **THEN** holo terminates and reaps the background probe without leaving it orphaned

### Requirement: Keyboard navigation

The screen SHALL support keyboard movement and focus in the stacks, services, and output panes. It SHALL show keys and the holo version with `?`. A Ctrl-C press SHALL dismiss the current dialog as Esc does. Ctrl-C releases and repeats SHALL have no effect.

#### Scenario: Move and focus

- **WHEN** the user presses the vertical arrows or `j` and `k`
- **THEN** the selection moves or the output scrolls in the focused pane
- **AND** Home, End, `g`, and `G` move to the first or last row
- **AND** the horizontal arrows and `h` and `l` focus stacks or services
- **AND** Tab and Shift-Tab cycle focus in either direction
- **AND** PgUp and PgDn scroll output from any pane

#### Scenario: Enter text in a dialog

- **WHEN** the palette or form is open
- **THEN** printable keys act as text inputs, subject to the focused control's keys

#### Scenario: Dismiss a dialog

- **WHEN** the user presses Ctrl-C in the palette, a form, a confirmation, or help
- **THEN** the screen stays open and dismisses the current dialog
- **AND** a form returns to the palette and a confirmation cancels the command
- **AND** any running action continues

### Requirement: Stack actions

The screen SHALL run one action at a time. Space SHALL toggle the selected service directory from the services pane. The keys `c`, `u`, and `d` SHALL run `holo docker config`, `up`, or `down` for the selected stack from either pane. The key `v` SHALL run `holo update --check`. A third Ctrl-C on a still-running Docker deployment action SHALL send SIGKILL to its process group.

#### Scenario: Confirm up or down

- **WHEN** the user presses `u` or `d`
- **THEN** the screen shows the exact command and runs it only after `y`
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Toggle a service

- **WHEN** the user presses Space on an enabled or disabled service directory
- **THEN** the screen runs `holo docker disable <stack>/<service>` or `holo docker enable <stack>/<service>`, respectively

#### Scenario: Action in progress

- **WHEN** an action is running and the user presses another action key or `q`
- **THEN** a footer hint explains that an action is running

#### Scenario: Interrupt an action from the main screen

- **WHEN** an action is running and the user presses Ctrl-C with no dialog open
- **THEN** the screen sends SIGINT to the action's process group
- **AND** a second Ctrl-C with no dialog open while the action still runs sends SIGTERM for `holo docker up`, `down`, `config`, or `restart` (or SIGKILL for other actions)
- **AND** a third Ctrl-C while a Docker deployment action still ignores SIGTERM sends SIGKILL to its process group

#### Scenario: A deployment exits while another process holds its output pipe

- **WHEN** `holo docker up`, `down`, `config` or `restart` exits while another process keeps its output pipe open
- **THEN** the pane shows the final status once it reads the available output
- **AND** if output keeps coming, Ctrl-C stops reading and shows the final status

#### Scenario: Leave the screen

- **WHEN** no action runs
- **AND** the user presses `q` outside text entry or Ctrl-C with no dialog open
- **THEN** the screen closes

#### Scenario: Interrupt a slow restart twice

- **GIVEN** a restart runs in the Output pane and the Docker client ignores the first interrupt
- **WHEN** the user presses Ctrl-C a second time
- **THEN** holo stops the Docker client and the pane finishes without waiting for the restart timeout

### Requirement: Action output

The screen SHALL capture output only for agent, agent init, completions, config, stack, env (list, unset, path), Docker (up, down, config, ls, ps, restart, enable, disable, new --image, templates), backup (ls, show, rm, verify, schedule show), plugin (ls, add, rm), system (btrfs status, doctor), and update --check. It SHALL show the last 2,000 lines in order and the exit status, keeping stored `holo env` values and resolved Compose output out of the pane.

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

- **WHEN** the user runs `system btrfs status`, `system doctor`, `backup schedule show`, `backup show`, `backup verify`, `agent`, `agent init`, `completions`, `docker ps`, `docker templates check`, `docker templates render`, or `docker restart` from the command palette
- **THEN** the screen runs the command in the Output pane without leaving the alternate screen
- **AND** no stored `holo env` value such as `RESTIC_PASSWORD` appears in the output

### Requirement: Screen styles

The screen SHALL use named ANSI colors, with words or symbols for each state. It SHALL keep focus and selection visible with text styles when `NO_COLOR` is set and nonempty.

#### Scenario: Responsive columns

- **WHEN** the terminal width drops below 100 columns
- **THEN** the template column is hidden
- **AND** below 80 columns, the route column is also hidden

#### Scenario: Service names in full

- **WHEN** the terminal has enough room for the service names and routes
- **THEN** the table shows them in full

#### Scenario: Space for service names and routes

- **WHEN** ROUTE is visible
- **THEN** SERVICE and ROUTE share space in proportion to the longest text in each column, including its header
- **AND** SERVICE gets at least two fifths of the shared space, up to the width it needs, and ROUTE gets the rest
- **AND** if SERVICE and ROUTE need more space, they use as much spare padding as needed from visible ENABLED, CONTAINER and TEMPLATE columns
- **AND** the table takes padding only beyond each column's widest entry or heading, whichever is wider
- **AND** if SERVICE and ROUTE already fit, the other columns keep their usual widths
- **AND** each heading fits
- **AND** if ROUTE needs less than its share, SERVICE can use the extra space up to the width it needs

#### Scenario: Space before the services pane border

- **WHEN** the screen shows the services table
- **THEN** each table row, including the headings, leaves at least one blank cell before the right border

#### Scenario: Shortened service names and routes

- **WHEN** a service name or route takes more space than its column
- **THEN** the table keeps the characters that fit with a final `…` inside the column

#### Scenario: Space for service names without routes

- **WHEN** ROUTE is hidden
- **THEN** SERVICE can take up to a quarter of the available space or leave 28 columns for ENABLED and CONTAINER, whichever gives SERVICE more space
- **AND** SERVICE takes only the space needed for its longest name or its heading, up to that limit

### Requirement: Command palette

The screen SHALL open a command palette with `:` while idle. It SHALL list every visible leaf command except `help` and `tui`, and every group that also runs with arguments of its own, such as `holo agent`, with its full command path and summary, plus a plugin entry. `Ctrl-U` SHALL clear the palette filter, and unhandled keys SHALL leave the selected item unchanged.

#### Scenario: Find a command

- **WHEN** the user types in the palette
- **THEN** it shows paths that contain the typed text, and paths that hold its letters in order from the start of a word, ignoring case and spaces in the query
- **AND** in a letters-in-order match, each later letter comes later in the same word or starts a later word
- **AND** it lists the best matches first: the whole path, a whole word of the path, the start of the path, the start of a word, any part, then the characters in order
- **AND** equal matches, and all entries while the query is empty, keep the order of the CLI
- **AND** Up and Down move the selection, `Ctrl-U` clears the filter, unhandled keys keep the current selection, Enter opens the form, and Esc closes the palette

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

### Requirement: Commands in the terminal

The screen SHALL run prompts, editors, env get/set, Docker logs/exec, backup create/upload/prune/schedule (daily, weekly, off), restore, real updates, plugins, and unknown commands with direct terminal access. It SHALL print the command first (redacting `docker exec` args as `<command>`). Background panics SHALL NOT alter terminal mode. After `holo update`, holo SHALL restart into `holo tui` whenever it succeeds or replaced the binary on disk.

#### Scenario: Return from a command

- **WHEN** a command runs in the terminal
- **THEN** it receives the normal terminal streams and job control
- **AND** the screen restores terminal settings, shows the result, and waits for Enter before returning and refreshing
- **AND** each line of the result and the prompt to press Enter start at the left edge
- **AND** input queued during the command is discarded

#### Scenario: Finish an update

- **WHEN** an update without `--check` succeeds and the user presses Enter
- **THEN** the new holo binary opens the terminal UI with its own command palette

#### Scenario: Finish a partial self-update

- **WHEN** an update without `--check` replaces the `holo` binary on disk, a later plugin or template step exits non-zero, and the user presses Enter
- **THEN** the new holo binary opens the terminal UI with its own command palette

#### Scenario: Terminal hand-off for backup prune

- **WHEN** the user runs `backup prune` from the command palette
- **THEN** holo hands off the terminal, prints the command before running it, restores the terminal on exit, and waits for Enter before refreshing

### Requirement: Confirm destructive commands

The screen SHALL require `y` before running Docker up, down, or restart, stack removal, plugin removal, env unset, backup creation without `--dry-run`, backup rm, backup upload, backup prune without `--dry-run`, backup schedule off, restore without `--dry-run`, `system btrfs nocow` without `--dry-run`, or update without `--check`.

#### Scenario: Confirm a command

- **WHEN** the screen asks for confirmation
- **THEN** it shows the command and runs it only after `y`
- **AND** Up and Down scroll a long command
- **AND** `n` or Esc cancels and Enter has no effect

#### Scenario: Upload deletes remote runs

- **WHEN** the user picks `backup upload` in the palette
- **THEN** the screen asks for `y` before it runs, because the upload can forget and prune expired runs on the remote

#### Scenario: Dry-run btrfs nocow skips confirmation

- **WHEN** the user submits `system btrfs nocow` with `--dry-run`
- **THEN** the screen hands off to the terminal without asking for `y`
- **AND** submitting `system btrfs nocow` without `--dry-run` asks for `y` first

#### Scenario: Confirm backup prune unless dry run

- **WHEN** the user submits `backup prune` without `--dry-run`
- **THEN** the screen asks for `y` before running
- **AND** submitting `backup prune --dry-run` skips confirmation

### Requirement: Mouse navigation

The mouse wheel SHALL move the selection or scroll the text in the pane
under the pointer without changing focus. While a dialog is open, the
wheel SHALL act as its vertical arrows. A left click SHALL focus the
pane or select its visible row. Outside the action menu, a click SHALL
run no command and change no dialog.

#### Scenario: Wheel over a pane

- **WHEN** the user rolls the wheel over the stacks or services pane
- **THEN** the selected row moves one row per notch
- **AND** the focus stays in the same pane

#### Scenario: Wheel over output

- **WHEN** the user rolls the wheel over the Output pane
- **THEN** the output scrolls three lines per notch and stops following new output
- **AND** End follows new output again when the Output pane has focus

#### Scenario: Mouse input during a dialog

- **WHEN** the user rolls the wheel or clicks while a dialog other than the action menu is open
- **THEN** the wheel acts as Up or Down in that dialog
- **AND** the click has no effect

#### Scenario: Click a row or pane

- **WHEN** the user left-clicks a row or the inside of a pane
- **THEN** that pane gets focus and a clicked row becomes selected
- **AND** a click on a table header or pane border has no effect

### Requirement: Mouse capture

`holo tui` SHALL capture the mouse while it shows its screen. It SHALL
turn off capture when it leaves the screen, including on quit, error,
panic, command hand-off, and self-update restart. Help SHALL show mouse
controls and explain how to copy text with capture on.

#### Scenario: Command in the terminal

- **WHEN** the user runs a command that uses the terminal itself
- **THEN** mouse capture turns off before the command starts
- **AND** capture turns back on when the TUI screen returns

#### Scenario: Exit or restart

- **WHEN** the TUI quits, exits with an error, panics, or restarts after an update
- **THEN** mouse capture is off when control leaves the TUI

### Requirement: Action menu

A right-click on a stack or service row SHALL select it and open a menu of
that row's commands at the pointer. Enter SHALL open the same menu for the
selected row of the focused Stacks or services pane. Each item SHALL show
its name, its key when it has one, and the exact `holo` command it runs.
An item SHALL run as its key or command list entry runs. The menu SHALL
not open while an action runs.

#### Scenario: Menu of a stack

- **WHEN** the user right-clicks a stack row
- **THEN** the menu lists Check, Start, Stop, Enable stack or Disable stack, and More commands…

#### Scenario: Menu of a service

- **WHEN** the user right-clicks a service row that has a folder
- **THEN** the menu lists Turn on or Turn off, Edit override, the Check, Start and Stop commands of its stack, and More commands…
- **AND** a helper row lists only the stack commands and More commands…

#### Scenario: Run an item

- **WHEN** the user presses Enter on an item or left-clicks it
- **THEN** the menu closes and the item's command runs
- **AND** Start and Stop ask for confirmation, and Edit override hands the terminal to the editor
- **AND** More commands… opens the command list

#### Scenario: Close the menu

- **WHEN** the user presses Esc or Ctrl-C, or clicks outside the menu
- **THEN** the menu closes and no command runs

#### Scenario: Menu while an action runs

- **WHEN** an action is running and the user right-clicks a row or presses Enter
- **THEN** no menu opens
- **AND** a footer hint explains that an action is running

### Requirement: Text input cursor

The terminal cursor SHALL appear only in the command list filter or the selected form text field. It SHALL mark where the next character goes, after the entered text.

#### Scenario: Type or erase text

- **WHEN** the user types or erases text in the filter or selected text field
- **THEN** the cursor follows the end of the input in terminal columns, including characters that take more than one column
- **AND** in an empty field the cursor marks where typing starts, even when a default value is visible

#### Scenario: Leave text input

- **WHEN** a toggle, count, or choice has focus, or the main screen, help, confirmation, action menu, or small-terminal message is visible
- **THEN** the cursor is hidden

### Requirement: Long text input

The focused input SHALL keep its end and the cursor visible on one row when the text is too wide. A wrapped command preview SHALL leave the cursor in the input row.

#### Scenario: Scroll a long field or filter

- **WHEN** entered text is too wide to show in full
- **THEN** the beginning of the input scrolls out of view and the cursor follows the last visible character

### Requirement: End a lost terminal session

While `holo tui` shows the screen or waits for Enter, it SHALL exit nonzero within about one second on SIGHUP, SIGTERM, external SIGINT/SIGQUIT (keeping inherited ignores), EOF/EIO on input, or a write error. It SHALL stop any Output pane process group and restore terminal settings, cursor, mouse capture, and alternate screen. The error SHALL be `terminal session ended` on SIGHUP/EOF/EIO/write error, `received SIGTERM` on SIGTERM alone, and name the signal on external SIGINT/SIGQUIT alone.

#### Scenario: Terminal closes

- **WHEN** the terminal closes on the main screen, in a dialog, while an Output pane command runs, or while holo waits for Enter after a command uses the terminal
- **THEN** holo exits with an error without waiting for input or a screen change
- **AND** if a pane command runs, holo stops its process group even if it ignores SIGINT

#### Scenario: SIGTERM with the terminal open

- **WHEN** the TUI receives SIGTERM while the terminal remains open
- **THEN** holo restores the terminal and exits with the error `received SIGTERM`
- **AND** if a pane command runs, holo stops its process group

#### Scenario: External SIGINT with the terminal open

- **WHEN** `holo tui` receives SIGINT or SIGQUIT directly from another process while the screen is open
- **THEN** holo restores terminal settings, stops any running Output pane process group, and exits with a nonzero status

#### Scenario: Terminal lost during restart

- **WHEN** holo loses the terminal or receives SIGTERM during a restart in the Output pane
- **THEN** holo stops the Docker client as well as the pane command

### Requirement: Backups view

The key `b` SHALL switch the main area between the stacks view and the backups view when no dialog is open. The backups view SHALL replace the Stacks pane and the services pane with one Backups pane, and keep the header, the Output pane and the footer. Tab and Shift-Tab SHALL move the focus between the Backups pane and the Output pane. The help SHALL list the keys of both views.

#### Scenario: Open the backups view

- **WHEN** the user presses `b` in the stacks view
- **THEN** the screen shows the Backups pane with the focus, and the Output pane below it

#### Scenario: Back to the stacks

- **WHEN** the user presses `b` in the backups view
- **THEN** the screen shows the Stacks pane and the services pane, with the stack that was selected before

### Requirement: Backups summary

The Backups pane SHALL start with three lines: `Local` (run count, repository size, and folder for `<backup_dir>/repo`, or `disabled (backup_keep_local = 0)` when zero), `Remote` (run count, repository size, and listing age for `<backup_remote>/<host>/repo`, or `not set`, `listing…`, or the last error), and `Schedule` (schedule, next run, and last start/result, or `off`). Sizes SHALL use the units of `holo backup ls`.

#### Scenario: No remote set

- **GIVEN** `backup_remote` is unset
- **WHEN** the backups view shows
- **THEN** the Remote line shows `not set`, and the screen runs no remote listing

#### Scenario: Remote list failed

- **GIVEN** listing the remote Restic repository fails
- **WHEN** the backups view lists the remote
- **THEN** the Remote line shows `cannot list` and the sanitized first error
- **AND** the table shows the local runs

#### Scenario: Direct-to-remote mode shows disabled local repo

- **GIVEN** `backup_keep_local` is `0` and `backup_remote` is set
- **WHEN** the backups view shows
- **THEN** the Local line reports that local backups are disabled (`backup_keep_local = 0`), and the Remote line shows the remote repository runs

### Requirement: Backup runs table

Below the summary, the Backups pane SHALL show one row per run timestamp from `<backup_dir>/repo` (when `backup_keep_local >= 1`) and `<backup_remote>/<host>/repo`, newest first, with columns RUN, STATE, APPS, SIZE, and WHERE. Each run SHALL show its state (`complete`, `failed: <n>`, or `incomplete`), app count, logical size, and WHERE (`local`, `remote`, or `both`).

#### Scenario: Runs in both places

- **GIVEN** `backup_keep_local` is `1`, `<backup_dir>/repo` holds `20261223T030000Z` and `20261222T030000Z`, and the remote repository holds `20261222T030000Z` and `20261220T030000Z`
- **WHEN** the backups view shows after a remote list
- **THEN** the table lists `20261223T030000Z` as `local`, `20261222T030000Z` as `both`, and `20261220T030000Z` as `remote`

### Requirement: Backups refresh

While the backups view shows, holo SHALL refresh `<backup_dir>/repo` (when `backup_keep_local >= 1`) with a single cancellable `restic snapshots --no-lock --json` call using summary tags (no per-run `restic dump` or lock files) on view open, `r`, command completion, or when `<backup_dir>/repo/snapshots` mtime changes (reusing cached local runs on unchanged automatic three-second ticks), plus schedule. At most one remote `--no-lock` list SHALL run at a time without blocking.

#### Scenario: Slow remote

- **GIVEN** `restic snapshots --no-lock --json` against the remote takes a minute
- **WHEN** the backups view lists the remote
- **THEN** the Remote line shows `listing…`, and keys and refreshes keep working

### Requirement: When the remote is listed

The screen SHALL list the remote Restic repository with `--no-lock` only when the view opens and the last list is missing, failed, or older than five minutes, when the user presses `r` in the view, when a command ends while the view shows, and when the effective hostname or `backup_remote` changes while the view shows (discarding cached and in-flight listings from the previous host or remote). A command that ends in the stacks view SHALL make the next opening of the view list the remote.

#### Scenario: Command in the stacks view

- **WHEN** a command ends while the stacks view shows
- **THEN** the screen runs no remote listing, and lists the remote when the user opens the backups view

#### Scenario: No list on every refresh

- **GIVEN** the backups view shows and the last remote list is one minute old
- **WHEN** three refreshes pass
- **THEN** the screen runs no remote listing

#### Scenario: Refresh by hand

- **WHEN** the user presses `r` in the backups view
- **THEN** the screen reads `<backup_dir>/repo` and the schedule again and lists the remote Restic repository

### Requirement: Incremental pane filter

Pressing `/` in the Stacks, services, or Backups pane SHALL open incremental case-insensitive substring filtering for that pane. While editing the filter, printable keys (including `q`) SHALL edit the query, Ctrl-U SHALL clear it, ↑/↓/Home/End SHALL move selection within matching rows, Enter SHALL keep a non-empty filter and return to normal navigation, and Esc or Ctrl-C SHALL clear the filter. Outside text entry, Esc SHALL clear an active filter and `/` SHALL edit it again.

#### Scenario: Filter services and act on a matching row

- **GIVEN** the selected stack has services `alpha` and `plex`
- **WHEN** the user focuses the services pane, presses `/`, types `plex`, presses Enter, and presses Space
- **THEN** only `plex` is shown in the services pane with `/plex` in its title
- **AND** Space acts on `plex`, not `alpha`
- **AND** pressing Esc clears the filter and keeps `plex` selected

#### Scenario: Filter stacks updates the services pane

- **GIVEN** stacks `infra` and `media` are registered
- **WHEN** the user focuses the Stacks pane, presses `/`, and types `med`
- **THEN** only `media` is shown in the Stacks pane and the services pane shows `media`'s services
- **AND** typing `q` appends `q` to the filter instead of closing the screen

#### Scenario: Filter backup runs by state or location

- **GIVEN** the Backups view has local, remote, and failed runs
- **WHEN** the user presses `/`, types `remote`, and presses Enter
- **THEN** only matching runs are shown
- **AND** pressing `b` to switch views clears the filter

#### Scenario: No matching rows

- **WHEN** a pane filter matches zero rows
- **THEN** the pane shows a dim empty-match message and selection is cleared
- **AND** pressing Esc restores all rows

### Requirement: Restic backup run actions

In the backups view, `c` SHALL run `holo backup create`, `u` SHALL run `holo backup upload`, and `p` SHALL run `holo backup prune` after confirmation. `i` (`backup show`), `v` (`backup verify`), and `x` (`backup rm`, confirmed) SHALL pass `--remote` for remote-only runs, and read actions SHALL also pass `--remote` when only the remote copy is finished. Enter SHALL open the action menu for finished local and remote runs.

#### Scenario: Run menu of a local run

- **WHEN** the user presses Enter on a finished local run
- **THEN** the menu offers Details, Verify, Restore dry run, Restore, Remove local, and More commands…
- **AND** Details runs `holo backup show <run>` in the Output pane without confirmation
- **AND** Restore and Remove local require confirmation

#### Scenario: Run menu of a remote-only run

- **WHEN** the user presses Enter on a finished remote-only run
- **THEN** the menu offers Details (`backup show <run> --remote`), Verify (`backup verify --remote`), Restore dry run (`restore <run> --remote --dry-run`), Restore (`restore <run> --remote`), Remove remote (`backup rm <run> --remote`), and More commands…
- **AND** Restore and Remove remote require confirmation

#### Scenario: Incomplete run rejects show and restore

- **GIVEN** a run in the table has state `incomplete`
- **WHEN** the user presses `i` on it
- **THEN** the footer says that the run is incomplete and runs no command
- **AND** pressing `x` asks for confirmation to remove the incomplete run

#### Scenario: Repository change cancels pending run menus and confirmations

- **GIVEN** a run action menu or confirmation is open in the backups view
- **WHEN** `backup_remote`, `backup_dir`, `hostname`, or `backup_keep_local` changes the target repository before the action runs
- **THEN** the screen cancels the stale menu or confirmation and runs no command against the new repository

### Requirement: Template questions from the screen

The screen SHALL run `docker new` with `--template`, and `docker configure`, with direct terminal access, so holo can ask the questions of a template.

#### Scenario: New service from a template

- **WHEN** the user runs `docker new` from the command palette with `media/plex` and the template `plex`
- **THEN** the command runs in the terminal and asks the questions
- **AND** the screen waits for Enter before it returns and refreshes

### Requirement: Single-line backup summary errors

The Backups summary `Remote` and `Schedule` lines SHALL collapse multi-line error messages and sanitize control characters onto a single line so errors cannot wrap or corrupt the summary header.

#### Scenario: Multi-line schedule or remote error stays on one line

- **GIVEN** the schedule check or remote list returns a multi-line error message
- **WHEN** the Backups summary renders
- **THEN** the error appears sanitized on one line without line breaks

### Requirement: Run system btrfs nocow in the terminal

The screen SHALL run `system btrfs nocow` with direct terminal access (matching `backup create` and `restore`) so progress output and interruption handling work directly on the terminal.

#### Scenario: Terminal hand-off for system btrfs nocow

- **WHEN** the user runs `system btrfs nocow` from the command palette
- **THEN** holo hands off the terminal, prints the command before running it, restores the terminal on exit, and waits for Enter before refreshing
