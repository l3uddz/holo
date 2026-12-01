# Design

## Context

- `holo-log` (`crates/holo-log/src/lib.rs`) sets up `tracing` with a formatter that prints icons to `io::stderr`. Every user-visible line goes through it, except `error_line`, which a signal path writes directly.
- **Archiving:** `helper.rs` (`Helper::archive`) runs the helper container. It saves the compressed stream from the helper's stdout with `hash_copy` on the host, so the host sees every compressed byte.
- **Extracting:** `Helper::extract` passes the archive `File` as the helper's stdin, so the host sees nothing.
- **rclone:** `rclone.rs` runs rclone with `--use-json-log` and reads each stderr line as JSON (#209).
- **Sizes:** `holo_backup::overview::size` formats sizes, such as `38.2 GiB`.

## Goals / Non-Goals

**Goals:**
- One progress line facility that every long step uses, correct on a terminal and in a journal.
- Exact totals where holo knows them, and an honest estimate where it does not.
- No change to the helper protocol, the archive format, or the speed of a backup.

**Non-Goals:** see proposal.md.

## Decisions

### `holo_log::Progress`

`crates/holo-log` gets a `Progress` type and owns the size format. `size` moves here, and `holo_backup::overview::size` re-exports it, so the TUI and the lists keep working.

- `Progress::start(label: &str, total: Total)` starts reporting. The label is the app name for archive and extract, or the run name for upload and download. `Total` is `Exact(u64)`, `Estimate(u64)` or `Unknown`.
- `Progress::set(done)` records the bytes done, and `Progress::set_total(Total)` changes the total. rclone learns its total late.
- When the value drops, holo removes the step from the active list, including on error or interrupt.
- **Text:** `<done>`, then ` of <total>` (`~<total>` for an estimate), then ` · <speed>/s`, then ` · about <time> left`.
  - The speed covers about the last ten seconds of samples.
  - The time left appears only when the total is known, the speed is above zero, and the bytes done are less than the total.
  - When the bytes done pass an estimate, the line drops the total and the time left.
  - Times read `m:ss` below an hour and `h:mm:ss` above it.
- **On a terminal**, `io::stderr().is_terminal()`: holo draws the indented detail text after `\r` and an erase-line code, at most every 200 ms.
- **Without a terminal:** holo prints the text for each running step as a normal `detail!` line every 30 seconds. The first line comes 30 seconds after that step starts. Debug builds read `HOLO_TEST_PROGRESS_MS` to shorten that interval for tests.
- **Clean output:** a terminal line must never mix with log lines. `init` installs a `MakeWriter` around stderr that takes one global lock. When it writes a log line, it first erases a drawn progress line, and then draws it again after the log line. `Progress` draws through the same lock.
- **Only one line:** the terminal shows the oldest step still running. When it ends, the next oldest step takes its place. Holo clears the line when the last step ends. While steps overlap, terminal and journal progress lines start with `<label>: `.
- **Debug format:** at `-vv` (debug), `Progress` prints nothing, because the detailed format would mix with it.

### Archiving

- `run.rs` looks for the newest local healthy run whose manifest has a complete archive of the same app. If it finds one, it passes that archive's `size` as `Total::Estimate`. Otherwise it passes `Unknown`.
- With `backup_keep_local` 1, the run that the new one replaces is usually there.
- `Helper::archive` gives `hash_copy` a callback that calls `Progress::set` with the bytes saved so far.

### Space check

- `run.rs` builds one estimate map, app name → archive size, from the newest local healthy run. The progress estimate and the space check share it.
- The estimate of a run is the size of `holo.tar.zst` plus the sizes of the selected apps that the map knows.
- Before the first container stop, holo compares the estimate with `verify::free_space(backup_dir)`.
- **Too little space:** holo fails with `backup_dir has <free> free, and the new run needs about <estimate>. Free space or set backup_dir to a larger disk`. It writes no run and stops no container.
- **No estimate:** an app with no earlier archive adds nothing to the estimate. When no app and no config archive is known, holo notes `· no earlier run to estimate the size of this run` and goes on.
- A dry run shows the estimate next to the free space it already prints, and does not fail.
- A full disk during the run stays handled as now: the `.partial` folder stays, and the containers start again.

### Extracting

- `Helper::extract` runs the helper with a piped stdin.
- A writer thread copies the archive file into the pipe in 128 KiB blocks and updates the progress. The total is `Total::Exact(archive.size)`.
- A broken pipe, because the helper exited, ends the thread quietly. The helper's exit status decides the result, as now.
- On interrupt, the existing kill of the helper ends the pipe, and with it the thread.

### Uploads and downloads

- The `copy` of an upload and of a download adds `--stats 5s --stats-log-level NOTICE`.
- `rclone.rs` reads a JSON log line that has a `stats` object as a progress update, using `stats.bytes` and `stats.totalBytes`. It feeds them to a `Progress` that `remote.rs` starts with `Total::Unknown`.
- Stats lines never count as the last message of an error, and never show as `-v` detail lines.
- The other rclone calls (`lsjson`, `check`, `copyto`, `cat`, `deletefile`, `purge`) get no stats flags.

### Crates and modules

- `holo-log`: `progress.rs` (the line, the lock, the writer), and `size` with its unit tests.
- `holo-backup`:
  - `helper.rs`: progress in `archive`, and the piped `extract`;
  - `run.rs`: the estimate;
  - `restore.rs`: the exact total;
  - `rclone.rs`: the stats flags and parse;
  - `remote.rs`: the progress around upload and download;
  - `overview.rs`: the re-export.

### Complexity and errors

- Each function stays below cognitive complexity 10, and nothing panics.
- A poisoned lock or a write error on stderr only skips drawing. It never fails a backup.

### Secrets

The progress line shows byte counts, speeds, times and, during overlap, the app or run name already used in the log. holo reads only `bytes` and `totalBytes` from rclone stats.

## Risks / Trade-offs

- [The estimate comes from an older run] → the `~` marks it, and the line drops it once the bytes done pass it.
- [A 30 s interval means a step under 30 s prints no progress without a terminal] → intended: short steps need none.
- [Piping the archive through holo costs one copy] → one extra memory copy costs little next to zstd decompression and the disk writes of the extract.

## Migration Plan

None.

## Open Questions

None.
