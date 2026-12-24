## ADDED Requirements

### Requirement: Restic backup run actions

In the backups view, `c` SHALL run `holo backup create`, `u` SHALL run `holo backup upload`, and `p` SHALL run `holo backup prune` (with `--remote` when only remote is active) after confirmation. `i` (`backup show`), `v` (`backup verify`), and `x` (`backup rm`, confirmed) SHALL pass `--remote` for remote-only runs. Enter SHALL open the action menu (Details, Verify, Restore dry run, Restore, Remove, More commands…) for both local and remote finished runs.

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

## MODIFIED Requirements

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

The screen SHALL list the remote Restic repository with `--no-lock` only when the view opens and the last list is missing, failed, or older than five minutes, when the user presses `r` in the view, and when a command ends while the view shows. A command that ends in the stacks view SHALL make the next opening of the view list the remote.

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

## REMOVED Requirements

### Requirement: Backup run actions

**Reason**: Replaced by `Restic backup run actions`, which drops `backup download` (`d`), adds `backup prune` (`p`), and allows inspect, verify, restore, and remove directly on remote runs.
**Migration**: Use Enter or `i`/`v`/`x` directly on remote runs, and `p` for `backup prune`.
