## Why

#468 made `holo docker up` and `config` fail when holo cannot check a stack's service folders. `up` first decides whether a stack without a base `compose.yml` has any service, and it did that with the lenient lookup. A stack whose only service folder holo cannot enter therefore counted as empty: `up` exited 0, noted that nothing starts and suggested `holo docker down`. Found in review round 28. This change delivers GitHub issue #472.

## What Changes

- The empty-stack decision of `up` uses the strict lookup, so `up` fails with the error of #468.

## Capabilities

### Modified Capabilities

- `stack-deployment`: service folders holo cannot check.

## Non-goals

- Any other change to the empty-stack note.

## Impact

No command, option or file change. Stacks holo can read deploy as before.
