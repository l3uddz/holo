# Tasks

Each task is one commit. Commit subjects follow AGENTS.md.

## 1. Progress line

- [x] 1.1 Add `crates/holo-log/src/progress.rs` as in the design: `Progress`, `Total`, the speed window, the text, terminal redraw at most every 200 ms, the 30 s detail line without a terminal (`HOLO_TEST_PROGRESS_MS` in debug builds only), the stderr `MakeWriter` with the shared lock that `init` installs, nothing at debug level, and the erase on drop. Move `size` from `crates/holo-backup/src/overview.rs` to `holo-log`, and re-export it there. Unit tests with an injected clock and writer: the text for known, estimated, passed and unknown totals; `m:ss` and `h:mm:ss`; a log line during progress on a terminal (erase, line, redraw); the 30 s lines without a terminal; and the erase on drop. Commit: `feat(log): add a progress line for long steps`.

## 2. Use it

- [x] 2.0 Space check: the estimate map from the newest healthy local run in `run.rs`, the check before the first stop, the error and the note, and the estimate in the dry run. End-to-end tests: too little space (use a debug-only `HOLO_TEST_FREE_SPACE` override of `verify::free_space`, listed in AGENTS.md), enough space, no earlier run, and the dry-run line. Commit: `feat(backup): refuse a backup that cannot fit in backup_dir`.
- [x] 2.1 Archive progress: the estimate map of task 2.0, and the `hash_copy` callback in `helper.rs`. Extract progress: a piped stdin with a writer thread in `Helper::extract`, and the exact total. End-to-end tests in `crates/holo/tests/backup.rs` with `HOLO_TEST_PROGRESS_MS`: progress detail lines under `→ archiving` and `→ extracting`, `~` only when an earlier run exists, and restore results unchanged. Commit: `feat(backup): show progress while archiving and extracting`.
- [x] 2.2 Transfer progress: the stats flags on the `copy` of uploads and downloads in `rclone.rs`, and the stats parse into `Progress`, kept out of messages and errors. Extend the fake `rclone` to print JSON stats lines on request. Tests: progress lines during an upload and a download, no stats text with `-v`, and no stats in an error. Commit: `feat(backup): show progress while uploading and downloading`.

## 3. Docs and checks

- [x] 3.1 Describe the progress line in `docs/backup.md`: what it shows, `~`, what a scheduled run's journal shows, and the restore and transfer lines. Update `AGENTS.md`: `progress.rs` in `holo-log`, and `HOLO_TEST_PROGRESS_MS` and `HOLO_TEST_FREE_SPACE` in the list of debug-only test variables. Describe the space check in `docs/backup.md` and its error in "If something goes wrong". Commit: `docs(backup): describe the progress line`.
- [x] 3.2 Run `openspec validate --all --strict` and `mise run ci`, and fix what they find.
