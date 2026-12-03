## Why

On an rclone `crypt` remote, `rclone check --one-way` finds no common hash, compares sizes only, and exits 0. An archive on the remote with the right size but other bytes, such as one left by an earlier upload that stopped, passed the check. holo then published the manifest, and retention could remove older good runs. Reproduced with rclone 1.76.0. This change delivers GitHub issue #360.

## What Changes

- At the first upload of a command, holo runs `rclone backend features` on the run folder. With a hash, it checks uploads with `rclone check` as before.
- Without one, it probes `rclone cryptcheck --one-way <empty folder> <run folder>`. When that succeeds, it checks uploads with `rclone cryptcheck`, which reads each remote nonce and encrypts the local file again, without a download.
- Otherwise it keeps `rclone check` and warns once that the check compares only file sizes.

## Capabilities

### Modified Capabilities

- `backup-remote`: upload a run, and a new requirement for the content check of an upload.

## Non-goals

- `rclone check --download`, which would download each run again after its upload.

## Impact

One `rclone backend features` call per command that uploads, and one probe on a remote without a hash. No command, option, preference or generated file changes.
