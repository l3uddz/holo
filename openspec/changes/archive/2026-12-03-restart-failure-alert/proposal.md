## Why

When Docker cannot start an app's containers again after a stop-mode archive, holo ends the run and keeps the recovery journal, but the scheduled alert shows `Apps 0` with no `Failed` line. A scheduled run has no terminal, so nothing tells the operator which app is still stopped. This change delivers GitHub issue #431.

## What Changes

- The end message of such a run names the app in its `Failed` line with the category `restart`, as in `alpha (restart)`.
- The record lives only in memory: the run stays unpublished, and stderr, the exit code and `backup-stopped` do not change.

## Capabilities

### Modified Capabilities

- `backup-schedule`: notification messages.

## Non-goals

- Naming the app when a later run's recovery fails before planning.

## Impact

Only the alert of a failed restart changes.
