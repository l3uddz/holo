## Why

Users can list (`holo backup ls`) and verify (`holo backup verify`) backup runs, but inspecting what a run contains requires opening `manifest.toml` by hand, and removing an unwanted or `.partial` local run requires deleting folders manually without holo's backup lock or safety checks.

## Issue

There is no GitHub issue for this change.

## What Changes

Add two commands under `holo backup`:

- `holo backup show [RUN]`: inspect a finished local backup run's `manifest.toml` (defaults to `latest`; accepts a run name, run folder path, or `latest`), printing run metadata, total size, archive table, and any archive errors, warnings, exclusions, or skipped files on stdout. Read-only, takes no backup lock.
- `holo backup rm <RUN>`: remove a local backup run (`YYYYMMDDTHHMMSSZ` or `YYYYMMDDTHHMMSSZ.partial`) from `backup_dir` under `BackupLock`, refusing `latest`, arbitrary paths, symlinks, non-directories, and protected folders inside run folders. Never modifies `backup_remote`.

TUI routing:
- Route `backup show` and `backup rm` to the Output pane, requiring `y` confirmation before `backup rm`.

No `holo config` preferences, `HOLO_*` environment variables, or generated files are added or changed.

## Compatibility

Existing stacks and backup runs work the same way. No migration note is needed in `docs/upgrade-notes.md`.

## Non-Goals

- Do not delete remote runs from `backup_remote` (remote cleanup stays under `holo backup upload` retention).
- Do not add `--json` output here (handled in a separate change).
- Do not add interactive TUI backup run detail modals here (handled in a separate TUI change).
