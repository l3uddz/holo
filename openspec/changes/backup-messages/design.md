## Context

The release-build checks of v0.11.0 on a btrfs host found six output problems (#90). They are all in `crates/holo-backup`. The behaviour of backup and restore stays the same.

## Goals / Non-Goals

**Goals:**
- Make every line holo prints during a backup or restore true and useful to the user.

**Non-Goals:**
- No change to stops, starts, archives or the restore steps.
- No new option.

## Decisions

### D1 The btrfs warning

`snapshot.rs` prints each stderr line of `btrfs property set` and `btrfs subvolume delete` as a `detail!`. As a user, btrfs-progs prints `WARNING: cannot read default subvolume id: Operation not permitted` on every delete. holo logs that exact line with `debug!` and keeps `detail!` for every other line.

Alternative: hide all btrfs output. This was rejected because other lines can matter.

### D2 Container names

`Containers::select` returns each selected container as an ID and a name. The name is the inspect `Name` without its leading `/`. Every message uses the name.

The journal gains `names`, a list parallel to `ids`, with a serde default. Recovery uses `ids` as before. Its messages use the name with the same index, or the first 12 characters of the ID when the name is missing. Docker accepts a name as well as an ID, but holo keeps starting by ID, so a renamed or recreated container is never started in its place.

### D3 Kept-running containers

During selection for a backup, a container that would be stopped but has `holo.backup.stop: "false"` goes into a separate list. The backup prints `detail!("keeping {name} running (holo.backup.stop: \"false\")")`, before its stops and in the dry run. Restore ignores the label, as before, so it has no such list.

### D4 Restore hint

The config step reports whether it wrote any file. A skipped identical file counts as no write. Each app restore reports whether it restarted a container. At the end:
- if any config or stack file was written: `run \`holo docker up\` when ready to deploy the restored stacks`;
- else, if some restored apps had no container to restart: `run \`holo docker up\` to start <app>, <app>`;
- else nothing.

An interrupted restore keeps its own note and prints no hint. A dry run prints no hint, as before.

### D5 Sizes

A new function `size(bytes) -> String` in `crates/holo-backup/src/verify.rs`, next to `free_space`, formats bytes in binary units:
- below 1 KiB, `B` with no decimal;
- otherwise one decimal and `KiB`, `MiB`, `GiB` or `TiB`.

The dry run prints `<size> free at <backup_dir>`, with `(created by the run)` when the folder doesn't exist yet. The restore error prints `need <size>, <size> free`.

`holo backup ls` keeps the format it prints today, because scripts may read it.

### D6 Folders without a service

`apps.rs` collects the unregistered folder names and prints one note, `folders in <data_dir> with no registered service, not backed up: a, b`, in byte order. The folder `containerd` is left out only when `data_dir` is exactly `/opt`. That is where containerd's `opt` plugin keeps its files by default. Elsewhere such a folder is an ordinary unknown folder.

## Risks / Trade-offs

- The containerd exception hard-codes one path. The maintainer chose it over a quieter level for every folder. The exception covers only `/opt/containerd`, so a real app folder named `containerd` under another `data_dir` is still reported.
- A journal from v0.11.0 has no names. A recovery from it shows short IDs, which is acceptable.
