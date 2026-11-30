## 1. Snapshot removal output

- [x] 1.1 In `snapshot.rs`, log the btrfs line `WARNING: cannot read default subvolume id: Operation not permitted` with `debug!`, and every other stderr line with `detail!`. Add a unit test of the filter, and an end-to-end case in `crates/holo/tests/backup.rs` with the fake `btrfs` printing that line and one other. Commit: `fix(backup): hide the btrfs default subvolume warning`.

## 2. Container names

- [x] 2.1 In `stops.rs`:
  - selection returns the ID and name of each container;
  - stop, start, recovery and dry-run lines use the name;
  - the journal gains `names`, with a serde default, and the 12-character ID fallback;
  - backup selection also returns the containers kept running by `holo.backup.stop: "false"`, and the backup and its dry run print `keeping <name> running (holo.backup.stop: "false")`.

  Update `restore.rs` and `run.rs` to match. Add unit tests for the journal fallback, and end-to-end assertions for the names and the kept-running line. Commit: `fix(backup): name containers and the ones kept running`.

## 3. Restore hint

- [x] 3.1 Report whether the config step wrote any file and whether each app restore restarted a container. End with the deploy hint, the start hint naming the apps, or no hint, as the restore spec says. Add end-to-end cases for an app with a running container (no hint) and an app without one (start hint). Commit: `fix(restore): give the docker up hint only when it is needed`.

## 4. Sizes

- [x] 4.1 Add the binary-unit size formatter beside `free_space` in `verify.rs`, with unit tests at the unit boundaries. Use it in the backup dry run, with `(created by the run)` when `backup_dir` doesn't exist, and in the free-space error of restore. Update the end-to-end assertions. Commit: `fix(backup): show sizes in binary units`.

## 5. Folders without a service

- [x] 5.1 In `apps.rs`, gather the unregistered data folders into one note in byte order, and leave out `containerd` only when `data_dir` is `/opt`. Add a unit test for the containerd rule with both data dirs, and update the end-to-end assertions. Commit: `fix(backup): note folders without a service in one line`.

## 6. Checks

- [x] 6.1 Check that the README needs no change for these messages, and update it if it quotes any of them.
- [x] 6.2 Run `openspec validate --all --strict` and `mise run ci`.
- [ ] 6.3 After the release, and with the maintainer's approval, check the new output on the test server with a throwaway app.
