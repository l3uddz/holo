## Why

Docker resumes a paused container to stop it. When a stop-mode backup or a restore stopped a paused container with a writable bind into the app, holo started it again afterwards with a plain `docker start`. A container paused on purpose, such as a worker held for maintenance, ran again, and holo said nothing. holo cannot pause it again without letting it run in between. This change delivers GitHub issue #392.

## What Changes

- holo reads whether each container is paused. When a container it would stop, including a namespace dependent, is paused, it fails the app before it stops anything, as it does for a `--rm` container: `container <name> is paused, and Docker resumes a paused container to stop it; unpause or stop it, then run again`.

## Capabilities

### Modified Capabilities

- `backup`: stop per app.
- `restore`: auto-remove containers during restore.

## Non-goals

- Pausing the container again after the backup.

## Impact

One more refusal of stop-mode backups and restores. Snapshot and live backups, and containers with `holo.backup.stop: "false"`, don't change. No command, option, preference or file changes.
