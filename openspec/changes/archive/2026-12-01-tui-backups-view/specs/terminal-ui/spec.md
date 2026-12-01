# Spec Delta

## ADDED Requirements

### Requirement: Backups view

The key `b` SHALL switch the main area between the stacks view and the backups view when no dialog is open. The backups view SHALL replace the Stacks pane and the services pane with one Backups pane, and keep the header, the Output pane and the footer. Tab and Shift-Tab SHALL move the focus between the Backups pane and the Output pane. The help SHALL list the keys of both views.

#### Scenario: Open the backups view

- **WHEN** the user presses `b` in the stacks view
- **THEN** the screen shows the Backups pane with the focus, and the Output pane below it

#### Scenario: Back to the stacks

- **WHEN** the user presses `b` in the backups view
- **THEN** the screen shows the Stacks pane and the services pane, with the stack that was selected before

### Requirement: Backups summary

The Backups pane SHALL start with three lines:
- `Local`, the number of runs in `backup_dir`, their total size, and the folder.
- `Remote`, the number of runs in `<backup_remote>/<host>` and their total size with the time of the list; or `not set`, `listing…`, or the error of the last list.
- `Schedule`, the schedule as `holo backup schedule show` prints it, the next run, and the last start and result; or `off`, or the error.

Sizes SHALL use the units of `holo backup ls`.

#### Scenario: No remote set

- **GIVEN** `backup_remote` is unset
- **WHEN** the backups view shows
- **THEN** the Remote line shows `not set`, and the screen runs no `rclone` command

#### Scenario: Remote list failed

- **GIVEN** `rclone lsf` fails
- **WHEN** the backups view lists the remote
- **THEN** the Remote line shows `cannot list` and the last line of rclone's error, and the table shows the local runs

### Requirement: Backup runs table

Below the summary, the Backups pane SHALL show one row per run name from `backup_dir` and from the host folder on the remote, newest first, with the columns RUN, STATE, APPS, SIZE and WHERE. A local run SHALL show its state (`complete`, `failed: <n>`, `incomplete` or `unreadable`), its number of apps and its size. A run only on the remote SHALL show `uploaded` or `incomplete`, `–` for APPS, and its remote size. WHERE SHALL be `local`, `remote`, or `both` when the remote run is uploaded.

#### Scenario: Runs in both places

- **GIVEN** the local runs `20261202T030000Z` and `20261201T030000Z`, and the uploaded remote runs `20261201T030000Z` and `20261120T030000Z`
- **WHEN** the backups view shows after a remote list
- **THEN** the table lists `20261202T030000Z` as `local`, `20261201T030000Z` as `both`, and `20261120T030000Z` as `remote`

### Requirement: Backups refresh

While the backups view shows, each refresh SHALL also read the runs in `backup_dir` and the schedule, without the backup lock and without changing any file. At most one remote list SHALL run at a time. A list SHALL never block the screen, and nothing from `rclone` SHALL reach the terminal.

#### Scenario: Slow remote

- **GIVEN** `rclone lsf` takes a minute
- **WHEN** the backups view lists the remote
- **THEN** the Remote line shows `listing…`, and keys and refreshes keep working

### Requirement: When the remote is listed

The screen SHALL list the remote with `rclone lsf` only when the view opens and the last list is missing, failed or older than five minutes, when the user presses `r` in the view, and when a command ends while the view shows. A command that ends in the stacks view SHALL make the next opening of the view list the remote.

#### Scenario: Command in the stacks view

- **WHEN** a command ends while the stacks view shows
- **THEN** the screen runs no `rclone` command, and lists the remote when the user opens the backups view

#### Scenario: No list on every refresh

- **GIVEN** the backups view shows and the last remote list is one minute old
- **WHEN** three refreshes pass
- **THEN** the screen runs no `rclone` command

#### Scenario: Refresh by hand

- **WHEN** the user presses `r` in the backups view
- **THEN** the screen reads `backup_dir` and the schedule again and lists the remote

### Requirement: Backup run actions

In the backups view, `c` SHALL run `holo backup create` and `u` SHALL run `holo backup upload`, both after confirmation. `v` SHALL run `holo backup verify <run>` for a selected finished local run in the Output pane. `d` SHALL run `holo backup download <run>` for a selected run that is uploaded and not in `backup_dir`. Enter SHALL open the action menu of the selected run. When a key does not apply to the selected row, the footer SHALL say why and no command SHALL run.

#### Scenario: Run menu of a local run

- **WHEN** the user presses Enter on a finished local run
- **THEN** the menu offers Verify, Restore dry run, Restore and More commands…
- **AND** Restore runs `holo restore <run>` only after confirmation

#### Scenario: Download a remote run

- **WHEN** the user presses `d` on a run that is only on the remote
- **THEN** the screen runs `holo backup download <run>` with the terminal

#### Scenario: Key that does not apply

- **WHEN** the user presses `v` on a run that is only on the remote
- **THEN** the footer says that the run is not in `backup_dir`, and no command runs
