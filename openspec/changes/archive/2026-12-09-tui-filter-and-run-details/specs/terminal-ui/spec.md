## ADDED Requirements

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

## MODIFIED Requirements

### Requirement: Backup run actions

In the backups view, `c` SHALL run `holo backup create` and `u` SHALL run `holo backup upload` after confirmation. `i` SHALL run `holo backup show <run>` and `v` SHALL run `holo backup verify <run>` for a finished local run in the Output pane. `d` SHALL download a remote-only uploaded run. `x` SHALL run `holo backup rm <run>` after confirmation for any local run. Enter SHALL open the run's action menu. Inapplicable keys SHALL show a footer hint without running a command.

#### Scenario: Run menu of a local run

- **WHEN** the user presses Enter on a finished local run
- **THEN** the menu offers Details, Verify, Restore dry run, Restore, Remove local, and More commands…
- **AND** Details runs `holo backup show <run>` in the Output pane without confirmation
- **AND** Restore and Remove local require confirmation

#### Scenario: Remove an incomplete local run

- **GIVEN** `<run>.partial` is in `backup_dir`
- **WHEN** the user selects `<run>.partial` and presses `x`
- **THEN** the screen asks for confirmation for `holo backup rm <run>.partial`
- **AND** pressing `i` on `<run>.partial` shows that the run is incomplete and runs no command

#### Scenario: Download a remote run

- **WHEN** the user presses `d` on a run that is only on the remote
- **THEN** the screen runs `holo backup download <run>` with the terminal

#### Scenario: Key that does not apply

- **WHEN** the user presses `i`, `v`, or `x` on a run that is only on the remote
- **THEN** the footer says that the run is not in `backup_dir`, and no command runs

#### Scenario: Download with a partial copy

- **GIVEN** an uploaded remote run and `<run>.partial` in `backup_dir`, left by an interrupted download
- **WHEN** the user selects the remote run and presses `d`
- **THEN** the footer says `An unfinished copy is in backup_dir. Remove it first.`, and no command runs
