## Why

The `holo tui` refresh worker sent a full snapshot to an unbounded channel every three seconds. While another command held the terminal, such as `holo backup create` waiting for Enter, the screen loop read none, so snapshots piled up and were all applied on return. This change delivers GitHub issue #362.

## What Changes

- The snapshot channel holds one snapshot. A full channel blocks the worker, so it runs no `docker ps` while the screen does not read.

## Capabilities

### Modified Capabilities

- `terminal-ui`: refresh.

## Non-goals

- A fresh refresh on return beyond the existing one after an action ends.

## Impact

No command, key or file changes.
