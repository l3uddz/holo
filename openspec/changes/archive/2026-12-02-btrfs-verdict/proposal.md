## Why

`holo system btrfs status` suggests a balance whenever data chunks hold at least 1 GiB of unused space and are under 75 % full. On two hosts the suggestion stayed right after the documented `btrfs balance start -dusage=50`, so the user could never clear it. Unused space inside allocated chunks costs no disk space when the filesystem trims; a balance matters only when unallocated space runs low. This change delivers GitHub issue #330.

## What Changes

- The verdict suggests a balance only when unallocated space is below 10 % of the filesystem size and data chunks hold at least 1 GiB of unused space.
- When unallocated space is low but the chunks hold less than 1 GiB of unused space, the verdict says that the filesystem is nearly full and that a balance would not help.
- Otherwise the verdict is `no balance needed`.
- `docs/host-setup.md` describes the new rule.

## Capabilities

### Modified Capabilities

- `btrfs-status`: the balance verdict.

## Non-goals

- Per-chunk usage, which needs root.

## Impact

No command, option, preference or generated file changes. Existing stacks deploy the same way.
