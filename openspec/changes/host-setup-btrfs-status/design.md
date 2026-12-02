## Context

btrfs publishes the state of each mounted filesystem under `/sys/fs/btrfs/<uuid>/`, and every user can read it. `/proc/self/mountinfo` names the device and subvolume of each mount. `holo-backup` already parses mountinfo in `walk.rs` for snapshots and mount points.

## Decisions

- **New crate `holo-system`.** It holds `holo system` and its `btrfs status` command, as each built-in command has its own crate. It owns the mountinfo parser (`mountinfo.rs`), which moves out of `holo-backup/src/walk.rs`, so one parser serves both crates. Its `Mount` gains the mount's root, filesystem type and source.
- **Finding the filesystem.** holo takes the mount with the longest mount point that contains the canonical `data_dir`. It must be btrfs. The source device's name (after following `/dev/mapper` links) is looked up in `/sys/fs/btrfs/*/devices/`. `data_dir` is the top of the filesystem when it is that mount point and the mount's root is `/`.
- **Numbers.** Size is the sum of `size` (512-byte sectors) of each device under `devices/`. Allocated and used come from `allocation/{data,metadata,system}/{total_bytes,bytes_used}`. Unallocated is size minus the `disk_total` of the three types (DUP metadata takes twice its logical size on the device), floored at zero. For a loop device, `devices/<name>/loop/backing_file` names the image file; holo shows its apparent size and its size on disk (allocated blocks × 512).
- **Reclaim.** In the kernel (checked against v6.12 `block-group.c` and `space-info.c`), `allocation/data/bg_reclaim_threshold` queues a block group for relocation only when a free makes its usage cross below the threshold. Block groups that are already mostly empty are picked up only when `periodic_reclaim` is 1, which sweeps all block groups once a chunk's worth of space has been freed. `dynamic_reclaim` replaces the threshold with one that grows only as unallocated space runs low. The top-level `bg_reclaim_threshold` is for zoned devices. So the line shows `on at <n>%` or `dynamic`, then `, periodic` when `periodic_reclaim` is 1, or `off`; a missing threshold file means the kernel does not support it, and a missing `periodic_reclaim` is treated as 0.
- **Verdict.** Slack is data allocated minus data used. With slack of at least 1 GiB and data used below 75 % of data allocated, holo says that the slack is unused space in data chunks that a balance can return as unallocated space. It does not claim disk space: with `discard=async` or `fstrim`, an image file may already be small, which the image file line shows. Otherwise it says no balance is needed. A running balance (`exclusive_operation` other than `none`) is shown on its own line.
- **Output.** A result, so it goes to stdout as aligned `label  value` lines. Errors go through anyhow to the binary.
- **Tests.** Debug builds read `HOLO_TEST_SYSFS` as the root in place of `/sys`, and the existing `HOLO_TEST_MOUNTINFO`. End-to-end tests build a fake sysfs tree and a sparse image file in a temporary folder.

## Secrets

The command reads no secret and prints only paths, sizes and settings.

## Risks

- Kernel sysfs names can change. A missing file shows as unknown, never as an error, except for the allocation files, without which the command cannot report and fails.
