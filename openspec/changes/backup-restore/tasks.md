# Tasks

Every commit must pass `mise run ci` on its own, because merge commits keep each one in the history of `main`. Each task names its commit. Tests go into the same commit as the behaviour they cover.

## 1. Check the helper on real Docker first

No commit. Ask the maintainer before running anything here.

- [ ] 1.1 Prove the helper idea on real Docker. This needs a static musl build of a small test program that writes a tar stream to stdout and reads a root-owned file, and a throwaway image name. Check that:
  - `docker import` of an empty tar gives an image that runs the bind-mounted static binary with `--read-only --network none --log-driver none --cap-drop ALL --cap-add DAC_READ_SEARCH --security-opt no-new-privileges --user 0:0`;
  - binary stdout arrives intact through `docker run` without `-t`;
  - AppArmor allows the read.

  Record the Docker version and the result in the PR. If the empty image doesn't run, switch D4 to a digest-pinned `busybox` image before building on it, and update the design.

## 2. Leftovers of the flat layout

Commit: `fix(cli): describe holo docker without core and app folders`

- [ ] 2.1 Fix the help line of `holo docker` in `crates/holo/src/main.rs`, and the core/app sentence of the project context in `openspec/config.yaml`.

  Verify: `holo --help` no longer says `core/*`, and `grep` finds no `core/*` outside the archive and the old-layout refusal.

## 3. The backup_dir preference

Commit: `feat(config): add the backup_dir preference`

- [ ] 3.1 Add `backup_dir` to `holo-config/src/key.rs` with its description. Compute its default `$HOME/holo-backups` in `lib.rs`, as `stacks_dir` does, and add an accessor.

  Verify with unit tests: the default from `HOME`, no default without `HOME`, and `HOLO_BACKUP_DIR` in the exports. Also update the cli.rs test for the default exports.

## 4. The backup lock, and holo update

Commit: `feat(update): refuse to update while a backup or restore runs`

- [ ] 4.1 `holo-config`: add the public `backup_lock_path`, and a small public guard that takes `backup.lock` with an exclusive non-blocking `flock` through rustix. It fails with "a backup or restore is running".
- [ ] 4.2 `holo-update`: `holo update` takes the guard for its whole run; `--check` doesn't take it.

  Verify with an `update.rs` test that holds the lock from the test process: `holo update` fails and installs nothing, and `--check` still works.

## 5. Dependencies

These go into the commit of task 6, because an unused dependency fails clippy's cargo group.

- [ ] 5.1 Add these to `[workspace.dependencies]`:
  - `zstd` with `zstdmt`;
  - `ignore`;
  - `signal-hook`;
  - the `tar` crate's `xattr` feature for the new crate only.

  Allow `BSD-2-Clause` in `deny.toml`.

  Verify: `mise run deny`, `mise run msrv` and `mise run build-musl` pass.

## 6. The holo-backup crate and the commands

Commit: `feat(backup): add the backup and restore commands`

- [ ] 6.1 Create `crates/holo-backup` with:
  - `BackupArgs` (`create`, `ls`, `verify`), `RestoreArgs` and `HelperArgs`;
  - `run_backup`, `run_restore` and `run_helper`;
  - workspace lints.

  Wire them into `crates/holo/src/main.rs`. `__helper` is hidden and dispatched before `Config::load`.
- [ ] 6.2 Move the example plugin named `backup` in `crates/holo/tests/update.rs` and in the README to another name.

  Verify with cli.rs tests: `holo --help` lists `backup` and `restore` but not `__helper`; `holo plugin add backup …` is refused as a built-in; and a `holo-backup` on `PATH` is not run.

## 7. Archive and unpack in the helper

Commit: `feat(backup): write and unpack app archives`

- [ ] 7.1 `archive.rs`:
  - a parallel walk with `ignore` (standard filters off, same filesystem, no links followed), with the gitignore matcher as entry filter;
  - files up to 1 MiB read ahead into a bounded queue of 256 entries, and one writer thread;
  - tar with PAX headers;
  - extended attributes as `SCHILY.xattr.*`, a hard-link map, and sparse files;
  - sockets skipped and counted, FIFOs and devices skipped with a warning, mount points not crossed;
  - an empty subvolume folder (inode 2 on btrfs) fails the app;
  - zstd level 3 with `available_parallelism` workers, to stdout;
  - the `holo-helper-result` line on stderr.
- [ ] 7.2 `extract.rs`:
  - unpack from stdin into a new folder with `unpack_in`;
  - refuse absolute and `..` members and never follow links;
  - restore owners, modes, times and extended attributes;
  - the `swap` and `remove` operations.

  Verify with unit tests in a temporary folder:
  - a round trip of files, folders, links, hard links, a sparse file, modes, times and a user extended attribute;
  - exclude patterns with and without `/`, a trailing `/`, a leading `/`, `**` and `!`;
  - a refused traversal member;
  - a skipped socket.

  Ownership is checked only when the tests run as root.

## 8. Helper container

Commit: `feat(backup): run the archive work in a helper container`

- [ ] 8.1 `helper.rs`:
  - make `holo-helper:empty` with `docker image inspect`, else `docker import -` fed an empty tar on stdin;
  - the base flags of D4 and the capabilities per operation;
  - same-path mounts of the binary and the folders, and a unique `--name`;
  - stdout streamed through a SHA-256 hasher into the 0600 file;
  - stderr lines shown as details, except the parsed result line;
  - exit codes 125 to 127 map to the static-binary error.
- [ ] 8.2 Add `crates/holo/tests/backup.rs`. Its fake `docker` models containers, mounts, labels, `ps`, `inspect`, `stop`, `start`, `kill`, `import` and `image inspect`, and runs the helper for `run`.

  Verify: a test that checks the exact `docker run` arguments, the single `docker import` on the first run, and the static-binary error.

## 9. Apps and rules

Commit: `feat(backup): choose apps and their exclude rules`

- [ ] 9.1 `holo-docker/src/view.rs`: the public `backup_view` with stacks, services (with `enabled`) and each stack's resolved configuration.
- [ ] 9.2 `apps.rs`:
  - each app's folder;
  - a note for an app without a data folder;
  - disabled services included;
  - warnings for named volumes and for binds under `data_dir` outside every app;
  - a note for folders without a service.
- [ ] 9.3 `rules.rs`:
  - parse `backup.toml` strictly;
  - attribute `holo.backup.skip` and `holo.backup.exclude` by bind, and fail on a label that binds no app or several;
  - merge in `--exclude`;
  - `skip`, overridden by an address;
  - check every pattern before any change.

  Verify with unit tests of the merge, the attribution and the strict file.

## 10. Runs, manifest and the config archive

Commit: `feat(backup): write runs with a manifest and the config archive`

- [ ] 10.1 `manifest.rs`:
  - format 1 and its fields;
  - the refusal of a newer format;
  - the UTC civil time stamp;
  - `.partial` and the final rename with folder syncs;
  - `latest`.
- [ ] 10.2 `config_archive.rs`: write `holo.tar.zst` as the user, with the config file, `env.toml` and each stack's files under `stacks/<index>/`. Leave out `compose.auto*.yml`, and fail on an unreadable file.
- [ ] 10.3 `backup_dir` checks: create it with mode 0700, and refuse it inside `data_dir`, a stack or the config folder.

  Verify with unit tests for the manifest round trip, the time stamp, the refused `backup_dir` and the members of the config archive. Add e2e tests: a full `--live` run writes the expected files with modes 0700 and 0600, and an unreadable stack file fails before any `docker` call. Also add the e2e tests of task 9: exclusions from all three places, a skipped app, a named override, an unattributable label, and the coverage warnings.

## 11. Stop per app

Commit: `feat(backup): stop the containers that write into an app`

- [ ] 11.1 `stops.rs`:
  - find writable binds into the folder from `docker ps -q` and `docker inspect --format`, which prints ID, mounts and the stop label, never `Env`;
  - honour `holo.backup.stop: "false"`;
  - warn about mounts of all of `data_dir`;
  - stop, then start the same IDs;
  - the `backup-stopped` journal, and its recovery at the start of each backup and restore.
- [ ] 11.2 `run.rs`: the guard, and the signal flag through `signal-hook`. On a signal, `docker kill` the helpers by name, start the containers, keep `.partial` and exit 130.

  Verify with e2e tests:
  - the order stop, archive, start;
  - a container labelled `stop: "false"` that isn't stopped;
  - containers started after a helper failure and after SIGINT, with exit 130;
  - journal recovery on the next run.

## 12. Snapshots

Commit: `feat(backup): read apps from one btrfs snapshot`

- [ ] 12.1 `snapshot.rs`:
  - the checks of D3, with the parsing of `/proc/self/mountinfo` in a pure function;
  - the `btrfs` commands as the user;
  - deletion in the guard;
  - the sweep of stale `.holo-snapshot-*`;
  - the printed commands when a delete fails.

  Apps on their own subvolume or mount fall back to a stop. Debug builds read `HOLO_TEST_SNAPSHOT=1`, which skips the filesystem checks.

  Verify with unit tests of the `mountinfo` parsing and the checks. Add e2e tests with a fake `btrfs`:
  - a snapshot run stops nothing and deletes the snapshot;
  - a stale snapshot is swept;
  - a failing app still deletes the snapshot;
  - a missing mount option falls back to a stop, with the note.

## 13. Parallel apps, failures, ls, verify and dry run

Commit: `feat(backup): list, verify and plan backup runs`

- [ ] 13.1 Run up to 3 helpers at once, or one at a time with fewer than 4 CPUs. A failed app doesn't stop the others; the manifest records it and holo exits 1.
- [ ] 13.2 `verify.rs`:
  - `holo backup ls` on stdout, newest first, with the states;
  - `holo backup verify [<run>]`, which checks each hash and decodes each archive to its end as the user.
- [ ] 13.3 `--dry-run` prints the plan of D3 and D6 and the free space, and changes nothing.

  Verify with e2e tests:
  - one failing app gives exit 1 and a manifest entry;
  - `ls` shows complete, failed and incomplete runs;
  - `verify` names a damaged archive;
  - `--dry-run` runs no `stop` and no `btrfs`, and writes no folder;
  - a second run fails on the lock.

## 14. Restore apps

Commit: `feat(restore): restore apps from a run`

- [ ] 14.1 `restore.rs`:
  - resolve `<run>`, refusing `.partial`;
  - check hashes, free space and addresses before any change;
  - extract into `.<name>.restore-<time>` through the helper;
  - stop every container that binds the folder;
  - `swap`, then start;
  - `--discard-old` through `remove`;
  - refuse a mount point;
  - `--dry-run`.

  Verify with e2e tests:
  - a swap with the old folder kept;
  - `--discard-old`;
  - no folder yet;
  - a damaged archive, too little space and an unknown address, each changing nothing;
  - a failed unpack leaves the live folder;
  - a traversal member is refused.

## 15. Restore the config and stacks

Commit: `feat(restore): rebuild the config and stacks on a new host`

- [ ] 15.1 `config_archive.rs`:
  - parse the archived config;
  - write `config.toml` and `env.toml` (0600) to the current path;
  - map stacks under the default `stacks_dir` to the new home folder and rewrite `[stacks]`;
  - skip identical files;
  - refuse different ones unless `--overwrite-config`, which renames them to `.replaced-<time>`;
  - list the host preferences to review;
  - the hint to run `holo docker up`.

  Verify with e2e tests:
  - a restore into an empty `HOLO_CONFIG` with another `HOME`;
  - the refusal over a different config;
  - `--overwrite-config`;
  - an unchanged config on the same host;
  - no token value in any output.

## 16. Documentation

Commit: `docs(readme): describe holo backup and holo restore`

- [ ] 16.1 README:
  - a section on backup and restore, with the run layout, the modes, `backup.toml`, the labels, `--exclude` and the `.gitignore` syntax;
  - the snapshot host setup: a subvolume owned by the user, `user_subvol_rm_allowed` and `btrfs-progs`;
  - the snapshot state after a power cut, and the stop fallback;
  - the new-host restore;
  - pruning old runs by hand;
  - `backup_dir` in the preference list;
  - the roadmap: remove backup and restore, and keep upload, scheduling, retention and encryption.

Commit: `docs(agents): describe the holo-backup crate`

- [ ] 16.2 AGENTS.md: the `holo-backup` crate and its modules, `view.rs`, the test file `crates/holo/tests/backup.rs`, and the rule that the helper runs only holo's own static binary.

  Verify: `typos` and `mise run check` pass.

## 17. Checks

- [ ] 17.1 Run `mise run ci`, and `openspec validate --all --strict`.
- [ ] 17.2 After asking the maintainer, run real checks with the release musl build:
  - on Docker, throwaway names: a stop-per-app round trip of a throwaway app, including a root-owned 0600 file and an ACL;
  - on a btrfs host with `user_subvol_rm_allowed`: a snapshot run, and that the snapshot is gone afterwards;
  - throughput on a large folder.

  Record the results in the PR, apart from the local checks.

## Workflow follow-up

- Sync the delta specs into `openspec/specs/` and archive the change in the same PR (`openspec archive backup-restore --yes`). Set the Purpose of the new `backup` and `restore` specs.
- Open the PR into `main` with `Closes #17`.
