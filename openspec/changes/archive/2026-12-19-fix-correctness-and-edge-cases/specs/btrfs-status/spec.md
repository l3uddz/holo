# Spec Delta

## MODIFIED Requirements

### Requirement: btrfs status

`holo system btrfs status` SHALL report the btrfs filesystem that holds `data_dir`, without root and without changing anything. It SHALL print aligned `label  value` lines on stdout: `filesystem` (the UUID), `mounted at`, `data_dir`, `device`, `image file` (only for a loop device), `size`, `data`, `metadata`, `reclaim`, `operation` (only while an exclusive operation such as a balance runs) and `verdict`. For mixed block groups, `mixed` SHALL replace `data` and `metadata`. It SHALL exit 0.

#### Scenario: Sparse image file

- **GIVEN** `data_dir` `/opt` is the top of a btrfs filesystem on `/dev/loop0`, whose image file is 256 GiB with 2 GiB on disk, with 7 GiB of data chunks allocated and 2 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `mounted at  /opt`, `data_dir  /opt, the top of the filesystem`, `image file` with the path, its size on disk and its size, and `data  2.0 GiB used of 7.0 GiB allocated`

#### Scenario: Mixed data and metadata block groups

- **GIVEN** `data_dir` lies on a btrfs filesystem whose sysfs exposes `allocation/mixed/` instead of separate `data` and `metadata` totals
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout prints a `mixed` row with the combined usage and allocation, computes `reclaim` and `unallocated` without double-counting, and exits with 0

#### Scenario: Not btrfs

- **GIVEN** `data_dir` is on another filesystem
- **WHEN** the user runs `holo system btrfs status`
- **THEN** holo fails with `data_dir <path> is not on a btrfs filesystem`
