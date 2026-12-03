## Why

holo reads the `holo.backup.*` labels and bind sources for backups from interpolated `docker compose config --format json` output. On Compose 5.8.1 that output doubles every literal `$`. holo used that spelling as is, so an exclude label written `/$$RECYCLE.BIN/`, which is the Compose way to write one `$`, matched nothing, and the backup silently kept the folder. The same doubling broke a bind source under a `data_dir` with a `$` in its path, for backups and for the bind-mount step of `holo docker up`. Found in review round 26. This change delivers GitHub issue #462.

## What Changes

- holo reads `$$` as one `$` in the backup labels and bind sources it takes from interpolated Compose output, and in the bind sources of the bind-mount step.
- `docs/backup.md` says to write `$$` for a literal `$` in a label.

## Capabilities

### Modified Capabilities

- `backup`: exclusions.

## Non-goals

- Changing how holo reads routes, conventions or other labels.

## Impact

Labels and paths without `$` behave as before. A run whose label held `$$` now records the pattern with one `$`.
