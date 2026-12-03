## Why

When the filesystem of a registered stack is not mounted, its path can be an empty folder. `holo stack disable` reported success and wrote `.disabled` there, so the stack was enabled again once the mount returned, and the next `holo docker up` included a stack the user had parked. `holo stack enable` said "already enabled" for a disabled stack in the same state. This change delivers GitHub issue #418.

## What Changes

- `holo stack enable` and `disable` open the registered stack as `holo docker new` and backup do. A folder with no service, no `compose.yml` and no `.holo-stack` fails with `stack <name> at <path> is not a stack`, which says to mount it or run `holo stack rm <name>`.

## Capabilities

### Modified Capabilities

- `stack-selection`: enable and disable a stack.

## Non-goals

- Detecting a missing mount in any other way than the empty folder.

## Impact

One more refusal of `holo stack enable` and `disable`. A stack that `holo stack new` or `holo stack add` made has its marker and is not affected.
