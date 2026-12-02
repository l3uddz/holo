## Why

With `dynamic_reclaim` on, the kernel shows the threshold it calculates in `bg_reclaim_threshold`. `holo system btrfs status` checked the threshold first, so it reported `on at <n>%` and hid that dynamic reclaim was on. The same deepest-mount lookup also existed in `holo-system` and `holo-backup`. This change delivers GitHub issue #337.

## What Changes

- The `reclaim` line checks `dynamic_reclaim` before the threshold.
- The deepest-mount lookup moves into `holo_system::mountinfo`, and both crates use it.

## Capabilities

### Modified Capabilities

- `btrfs-status`: the reclaim setting.

## Non-goals

- Showing the calculated dynamic threshold.

## Impact

No command, option, preference or generated file changes.
