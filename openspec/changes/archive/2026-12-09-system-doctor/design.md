## Architecture

### Module Ownership

- `crates/holo-system/src/doctor.rs` (new module): owns `holo system doctor`, running each read-only check and rendering aligned `[status, check, detail]` rows via `holo_log::write_rows`.
- `crates/holo-system/src/btrfs.rs`: exposes a crate-internal helper (`btrfs::check_dir`) so `doctor` reuses the exact mountinfo, sysfs, and balance-verdict logic without duplicating it.
- `crates/holo-system/src/lib.rs`: adds `Doctor` to `SystemCommand` and changes `holo_system::run` to return `Result<ExitCode>`.
- `crates/holo/src/main.rs`: returns the `ExitCode` from `holo_system::run`.
- `crates/holo-tui/src/action.rs`: adds `system doctor` to `PANE_COMMANDS`.

### Checks

Each check returns `Check { status: Status, name: &'static str, detail: String }` where `Status` is `Ok`, `Warn`, `Fail`, or `Skip`:

1. `docker`: runs `docker version --format {{.Server.Version}}` with `Stdio::null()` stdin; `fail` if missing from `PATH` or daemon unreachable, `ok` with version otherwise.
2. `compose`: runs `docker compose version --short` (skipped if `docker` binary was not found); `ok` with version, `fail` otherwise.
3. `config`: checks `config.path()` exists and whether `uid` and `gid` are set (`warn` if file missing or `uid`/`gid` unset, `ok` otherwise).
4. `env`: checks `config.env_path()`; `skip` if absent, `warn` if mode has group/other bits (`mode & 0o077 != 0`), `ok` with mode and variable count otherwise.
5. `data_dir`: checks `config.data_dir()`; `ok` if directory, `warn` if missing, `fail` if exists and not a directory.
6. `btrfs`: checks `mountinfo` for canonicalized `data_dir`; `skip` if `data_dir` unavailable or non-btrfs (naming fstype), `ok` or `warn` (when unallocated space is low or sysfs unreadable) when on btrfs.
7. `stacks`: checks `config.stacks()`; `warn` if none registered, `fail` if any registered stack path is missing or not a directory, `ok` with registered/enabled/disabled counts otherwise.
8. `rclone`: `skip` if `backup_remote` is unset; otherwise runs `rclone version`, returning `ok` with first output line or `fail` if missing/failing.
9. `credentials`: checks presence (non-empty in `config.variable` or process env) of `GHCR_TOKEN`, `CLOUDFLARE_API_TOKEN`, `TUNNEL_TOKEN`, `PUSHOVER_APP_TOKEN`, `PUSHOVER_USER_KEY`. Returns `skip` if none set, `warn` if only one of the two Pushover variables is set, `ok` with variable names otherwise.

### Privacy and Secrets

- External checks (`docker`, `rclone`) do NOT receive `config.exports()` so stored `holo env` secrets are never passed to diagnostic subprocesses.
- `env` and `credentials` never read or print secret values (not even masked forms), only permissions, counts, and known variable names.
- Subprocess stderr/diagnostics are discarded so sensitive host context details never leak into doctor output.

### Complexity

Each check lives in its own small function (cognitive complexity < 10), uses no `unsafe`, `unwrap`, `expect`, or `panic` outside tests, and returns `ExitCode::FAILURE` only when at least one check has status `Fail`.
