# Design

## Context

`holo tui` (`crates/holo-tui`) draws the stacks view from `holo_docker::overview`, which a background thread in `refresh.rs` loads every three seconds. Commands run through `action.rs`, which decides whether they run in the Output pane or with the terminal, and whether they need confirmation. `holo-tui` does not depend on `holo-backup` yet.

In `crates/holo-backup`, `verify::ls` prints the local runs, `remote::Remote::print_runs` prints the remote runs, and `schedule::UnitFiles::show` prints the schedule. Each reads its facts and prints them in one function. The remote commands run `rclone` through `signals::Interrupt`, which installs signal handlers. The TUI has its own signal handling and owns the terminal, so it cannot use that path, and nothing may print to stderr while the TUI draws.

## Goals / Non-Goals

**Goals:**
- One source for the facts that `holo backup ls`, `ls --remote` and `schedule show` print and that the view shows.
- A view that never blocks the screen: every read runs on a background thread.
- Few `rclone` calls: the remote list runs on demand, not on every refresh.

**Non-Goals:** see proposal.md.

## Decisions

### Shared summaries in `holo-backup`

A new public module `crates/holo-backup/src/overview.rs` returns plain data and prints nothing:

- `local_runs(&Config) -> Result<Vec<LocalRun>>`: the runs of `backup_dir`, newest first. A `LocalRun` holds the name, the state (complete, failed with a count, incomplete, or unreadable), the number of apps, the size in bytes, and the modes. An unreadable manifest gives the state `unreadable` instead of an error. `holo backup ls` keeps its current behaviour: it fails and names the run when a manifest is unreadable.
- `remote_runs(&Config) -> Result<Option<RemoteList>>`: `None` when `backup_remote` is unset. A `RemoteList` holds the location (`<backup_remote>/<host>`) and the runs (name, uploaded or not, size). It runs `rclone lsf` without the signal tracker: the command keeps the filter variables removed, `--log-level NOTICE`, its own process group and a null stdin, and it captures stderr instead of showing it. An error names the last line of rclone's stderr. The CLI keeps using `Interrupt` for its own listing and shows stderr as now; both build the command and parse the listing with the same functions in `rclone.rs` and `remote.rs`.
- `schedule() -> Result<ScheduleStatus>`: off, or the schedule text, the next run, the last start and the last result (`running`, `success`, `failed` or `-`), from the same unit file and `systemctl --user show` reads as `schedule show`.
- `size(u64) -> String`: the existing formatter in `verify.rs`, made public through this module.

`verify::ls`, `Remote::print_runs` and `UnitFiles::show` print from these functions, so their output stays byte for byte the same.

### Data flow in `holo-tui`

- `refresh.rs` loads, on each tick and on request, the stack overview as now, and, while the backups view shows, the local runs and the schedule. The thread learns which view shows through a shared flag. A failure of one part sets an error text for that part and keeps the rest.
- A new module `crates/holo-tui/src/backups.rs` owns the view state: the last local runs, the last remote list or its error, the time of that list, whether a list runs, the schedule, the table selection, and the merge of local and remote runs into rows.
- The remote list runs on its own thread, started from `backups.rs`, at most one at a time. A request during a running list runs once more after it. The view requests a list when it opens and its last list is older than five minutes or failed, when the user presses `r`, and when a command ends while the view shows. A command that ends in the stacks view only marks the list stale, so the next opening lists again and other commands cost no `rclone` call. The result comes back over a channel, as the overview does. When the user leaves the TUI, a running `rclone lsf` ends by itself; the TUI does not wait for it.
- `screen.rs` draws the backups view when it shows, with the Output pane and footer as now. `state.rs` gets the `b` key, the focus of the backups pane, and the keys of that view. The action menu in `menu.rs` gets the items for a run. `action.rs` already routes the backup commands; it needs no change beyond tests.

### Rows

Rows are the union of local and remote run names, newest first. A local run shows its local state, apps and size. A run only on the remote shows `uploaded` or `incomplete`, `–` for apps, and the remote size. WHERE is `local`, `remote` or `both`; `both` needs an uploaded remote run. Before the first remote list, or when it failed, rows show only local runs, and WHERE says `local`.

### Keys

- `c` and `u` run `holo backup create` and `holo backup upload`, with confirmation, from either pane of the view.
- `v` runs `holo backup verify <run>` for a selected finished local run, in the Output pane.
- `d` runs `holo backup download <run>` for a selected run that is uploaded and not local.
- Enter opens the action menu of the selected run: Verify and Restore dry run for a finished local run, Restore (with confirmation) for a finished local run, Download for an uploaded run that is not local, and More commands….
- A key that does not apply to the selected row shows a footer hint and runs nothing.
- `b` switches back to the stacks view, and `r` refreshes both the local facts and the remote list.

### Complexity and errors

Each function stays below cognitive complexity 10. Library functions return `anyhow` errors with context. The view shows errors as text and never panics.

### Secrets

The view shows run names, sizes, the remote location and the schedule. `rclone` gets only the remote path, as the CLI does. Its stderr is captured, and only its last line appears in the view, at the NOTICE level where rclone prints no credentials. The `holo env` variables are not passed to `rclone`, as today.

## Risks / Trade-offs

- [The remote list is minutes old] → the Remote line shows the time of the last list, and `r` lists again.
- [A slow provider] → the list runs on its own thread, and the Remote line shows `listing…` until it ends.
- [Two calls to `systemctl` every three seconds while the view shows] → acceptable for a local user bus; they stop when the user switches back.

## Migration Plan

None. The CLI output does not change.

## Open Questions

None.
