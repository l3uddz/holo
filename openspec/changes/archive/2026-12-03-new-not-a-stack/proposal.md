## Why

When the filesystem of a registered stack is not mounted, its path can still exist as an empty folder. `holo docker new <stack>/<name>` wrote the service there. The folder then passed holo's stack check, which turned off the guards that `up`, DNS and backup have for an empty mount point, and the file disappeared from view when the mount returned. This change delivers GitHub issue #411.

## What Changes

- `holo docker new` opens a registered stack as backup does: a folder with no service, no `compose.yml` and no `.holo-stack` fails with `stack <name> at <path> is not a stack`, which says to mount it or run `holo stack rm <name>`. holo creates nothing.

## Capabilities

### Modified Capabilities

- `service-management`: create a service from an image.

## Non-goals

- Detecting a missing mount in any other way than the empty folder.

## Impact

One more refusal of `holo docker new`. A stack that `holo stack new` or `holo stack add` made has its `.holo-stack` marker and is not affected.
