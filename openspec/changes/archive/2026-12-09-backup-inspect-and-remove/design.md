## Architecture

### Module Ownership

- `crates/holo-backup/src/inspect.rs` (new module): owns `show` and `rm`, plus pure formatting helpers for manifest details.
- `crates/holo-backup/src/lib.rs`: adds `Show` and `Rm` variants to `BackupCommand` and dispatches them to `inspect::show` and `inspect::rm`.
- `crates/holo-tui/src/action.rs`: routes `backup show` and `backup rm` to `PANE_COMMANDS` and adds `backup rm` to `CONFIRM_COMMANDS`.

### `holo backup show [RUN]`

- Resolves `run` via `verify::run_dir(config, run)?` (supports `latest`, timestamp name in `backup_dir`, or explicit run folder path; rejects `.partial` runs as incomplete).
- Reads `Manifest::read(&dir)?` without taking `BackupLock`.
- Prints on stdout:
  - Aligned metadata rows (`run` with relative age via `table::name_and_age`, `state`, `host`, `holo`, `data_dir`, `owner`, `stacks`, `total`).
  - Blank line followed by aligned archive rows (`target`, `status`, `mode`, `size`, `files`) via `holo_log::write_rows`, with no trailing blank cells.
  - Optional indented details lines for any archive that recorded an `error`, non-zero `warnings`, exclusion `rules`, or `skipped` paths.
- Returns `ExitCode::SUCCESS`.

### `holo backup rm <RUN>`

- Validates `<RUN>` before touching disk or taking the lock: `is_timestamp(run.strip_suffix(".partial").unwrap_or(run).as_bytes())` must hold, which rejects `latest`, relative/absolute paths, traversal segments, and unexpected filenames.
- Takes `BackupLock::take(config.path())?` so deletion cannot race with `create`, `upload`, `download`, or `restore`.
- Resolves and validates `backup_dir` via `manifest::backup_dir(config)?`, enforcing the existing protected-folder checks (`data_dir`, config dir, and registered stacks).
- Inspects `fs::symlink_metadata(&target)`: fails cleanly when missing (`NotFound`), when the entry is a symbolic link, or when it is not a directory.
- Removes the directory with `fs::remove_dir_all(&target)` and logs `done!("removed local run {run}")`. Never touches `backup_remote`.

### Privacy and Secrets

- `manifest.toml` holds only run metadata, archive sizes/hashes, exclusion patterns, skipped filenames, and errors — never secret values from `env.toml` or archive contents. `show` prints only those manifest fields.
- `rm` prints only the run name and never reads or logs archive contents.

### Complexity

Every helper keeps cognitive complexity below 10, returns `anyhow::Result` with context, and uses no `unsafe`, `unwrap`, `expect`, or `panic` outside tests.
