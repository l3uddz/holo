## Why

A service whose `compose.yml` is a relative link to a file outside the stack backs up its app data. But a whole `holo restore latest` and its dry run failed with ``app `<name>` is not registered``. Restore found services in its staged copy of the stack, where the link points at a missing file. This change delivers GitHub issue #371.

## What Changes

- In a staged stack, a visible entry also counts as a service when the entry or its `compose.yml` is a link to a missing target. Backup refuses dangling links in a live stack, so such a link resolved when the run was made.

## Capabilities

### Modified Capabilities

- `restore`: checks before any change.

## Non-goals

- Resolving the link against the destination, whose target may not exist on a new host.

## Impact

Restore accepts more runs; no restore that works today changes. No command, option, preference or generated file changes.
