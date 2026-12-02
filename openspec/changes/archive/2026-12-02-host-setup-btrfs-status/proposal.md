## Why

When `data_dir` is a btrfs filesystem, space that apps free can stay in allocated chunks. On a sparse image file, this can keep the image file large. A user has no easy way to see this, and no page tells a new user how to prepare a host for holo. This change delivers GitHub issue #318.

## What Changes

- New page `docs/host-setup.md`, "Set up a host", for a headless Debian 13 (trixie) or Ubuntu server. It covers:
  - base packages, zsh with oh-my-zsh, and unattended security updates;
  - Docker, the `docker` group and `/etc/docker/daemon.json`;
  - mise with `gh`, `btop`, `topgrade` and `rclone`;
  - `/opt` as its own btrfs filesystem on a partition, an LVM volume or a sparse image file, with its mount options and `fstrim.timer`;
  - the kernel's automatic block group reclaim, made permanent with `tmpfiles.d`;
  - UDP buffer sizes for QUIC, lingering, the timezone, installing holo, and checking the host.
- New built-in command `holo system btrfs status`. It reads `/proc/self/mountinfo` and `/sys` as the user and prints, for the btrfs filesystem that holds `data_dir`: the filesystem, where it is mounted, whether `data_dir` is its top, the device and a loop device's image file, the size and unallocated space, data and metadata allocated against used, automatic reclaim, a running exclusive operation, and a verdict on whether a balance would free space.
- `docs/backup.md` points its snapshot setup to the new page.

## Capabilities

### New Capabilities

- `btrfs-status`: `holo system btrfs status`.

### Modified Capabilities

- `cli`: `system` joins the built-in commands.

## Non-goals

- A balance or trim that holo runs, schedules or reports in Pushover. Both need root on the whole filesystem.
- Filesystems other than btrfs.
- SSH hardening, firewalls and VPNs, beyond a warning that Docker's published ports bypass `ufw`.

## Impact

No preference and no generated file changes. A plugin named `holo-system` can no longer be called as `holo system`. Existing stacks deploy the same way.
