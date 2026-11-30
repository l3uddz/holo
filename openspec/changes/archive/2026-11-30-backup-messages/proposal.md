## Why

The release-build checks of `holo backup` and `holo restore` on a real btrfs host passed, but six messages were noisy, unclear or wrong (#90):

- a harmless btrfs warning follows every snapshot run and reads like an app error;
- containers appear as 64-character IDs;
- an app-only restore ends with a hint about restored stacks;
- nothing tells the user that a container stays running because of `holo.backup.stop: "false"`;
- sizes appear in raw bytes;
- every run on a host with `data_dir` at `/opt` notes containerd's own folder `/opt/containerd` as an app folder without a service.

## What Changes

- holo hides the line `WARNING: cannot read default subvolume id: Operation not permitted` that `btrfs subvolume delete` prints as a user, and keeps it in debug output. Other `btrfs` output still shows.
- Stop, start, dry-run and recovery messages name containers by name. The stop journal `backup-stopped` keeps the container IDs and adds their names. A journal without names still reads, and its containers appear by short ID.
- A backup, and its dry run, list each container that stays running because of `holo.backup.stop: "false"`.
- `holo restore` ends with a `holo docker up` hint only when it is needed:
  - when it wrote config or stack files, the hint is to deploy the restored stacks;
  - otherwise, when a restored app had no running container to restart, the hint names those apps;
  - otherwise there is no hint.
- The dry run of `holo backup create` and the free-space error of `holo restore` give sizes in binary units with one decimal, such as `38.2 GiB`. The dry run says when the run will create `backup_dir`.
- Data folders without a registered service appear in one note per run instead of one note each. holo leaves out `/opt/containerd`, containerd's own folder, from that note.

Non-goals:
- no change to what holo archives, restores, stops or starts, or to the archive and manifest formats;
- no new option or preference;
- no change to how `--verbose` works.

Commands, options, preferences and generated files: no command, option or preference is added or removed. The stop journal `backup-stopped` gains the container names. Existing stacks deploy the same way, and no README migration note is needed.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `backup`: snapshot removal output, container names, kept-running containers, the note about folders without a service, and sizes in the dry run.
- `restore`: the final hint and the free-space error.

## Impact

- `crates/holo-backup`:
  - `snapshot.rs`: hides the btrfs line;
  - `stops.rs`: names, the journal and the kept-running list;
  - `run.rs`: the dry run;
  - `apps.rs`: the folder note;
  - `restore.rs`: the hint and the space error;
  - a new size formatter.
- `crates/holo/tests/backup.rs` and unit tests.
- `openspec/specs/backup` and `openspec/specs/restore`.

Delivers #90.
