# btrfs-status Specification

## Purpose

Define what `holo system btrfs status` reports about the btrfs filesystem that holds `data_dir`, read without root and without changing anything.

## Requirements

### Requirement: btrfs status

`holo system btrfs status` SHALL report the btrfs filesystem that holds `data_dir`, without root and without changing anything. It SHALL print aligned `label  value` lines on stdout: `filesystem` (the UUID), `mounted at`, `data_dir`, `device`, `image file` (only for a loop device), `size`, `data`, `metadata`, `reclaim`, `operation` (only while an exclusive operation such as a balance runs) and `verdict`. It SHALL exit 0.

#### Scenario: Sparse image file

- **GIVEN** `data_dir` `/opt` is the top of a btrfs filesystem on `/dev/loop0`, whose image file is 256 GiB with 2 GiB on disk, with 7 GiB of data chunks allocated and 2 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `mounted at  /opt`, `data_dir  /opt, the top of the filesystem`, `image file` with the path, its size on disk and its size, and `data  2.0 GiB used of 7.0 GiB allocated`

#### Scenario: Not btrfs

- **GIVEN** `data_dir` is on another filesystem
- **WHEN** the user runs `holo system btrfs status`
- **THEN** holo fails with `data_dir <path> is not on a btrfs filesystem`

### Requirement: Size and unallocated space

The `size` line SHALL show the total size of the filesystem's devices and the space that no chunk uses, counting each chunk as often as its profile stores it, such as twice for DUP metadata.

#### Scenario: DUP metadata

- **GIVEN** a 256 GiB device with 7 GiB of single data chunks and 1 GiB of DUP metadata chunks
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `size  256.0 GiB, 247.0 GiB unallocated`

### Requirement: data_dir inside a larger filesystem

When `data_dir` is not the mount point of its filesystem, or the mount's root is not `/`, the `data_dir` line SHALL say that it is inside the filesystem, and that reclaim and balance act on the whole filesystem.

#### Scenario: Subvolume of the root filesystem

- **GIVEN** `data_dir` `/srv/apps` is a folder inside the btrfs filesystem mounted at `/`
- **WHEN** the user runs `holo system btrfs status`
- **THEN** the `data_dir` line says `/srv/apps, inside the filesystem; reclaim and balance act on all of it`

### Requirement: Reclaim setting

The `reclaim` line SHALL show `on at <n>%` when the data `bg_reclaim_threshold` is above 0, `dynamic` when it is 0 and `dynamic_reclaim` is 1, and `off` otherwise. When `periodic_reclaim` is 1 and reclaim is not off, the line SHALL end with `, periodic`. It SHALL show `not supported by this kernel` when the threshold file does not exist.

#### Scenario: Reclaim off

- **GIVEN** `bg_reclaim_threshold` and `dynamic_reclaim` are 0
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `reclaim  off`

#### Scenario: Periodic reclaim

- **GIVEN** `bg_reclaim_threshold` is 50 and `periodic_reclaim` is 1
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `reclaim  on at 50%, periodic`

### Requirement: Balance verdict

The slack SHALL be data allocated minus data used. When the slack is at least 1 GiB and data used is below 75 % of data allocated, the verdict SHALL be `<slack> of data chunks is unused; a balance can return it`. Otherwise it SHALL be `no balance needed`.

#### Scenario: Mostly empty chunks

- **GIVEN** 7 GiB of data chunks allocated and 2 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `verdict  5.0 GiB of data chunks is unused; a balance can return it`

#### Scenario: Full chunks

- **GIVEN** 7 GiB of data chunks allocated and 6.5 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `verdict  no balance needed`
