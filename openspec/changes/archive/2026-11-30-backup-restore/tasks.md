# Tasks

Every commit must pass `mise run ci` on its own, because merge commits keep each one in the history of `main`. So the work is built in working slices:
- each commit adds a command that works, and uses every module and dependency it adds;
- tests go into the same commit as the behaviour they cover;
- no `docker` or `btrfs` command that changes state runs on a real host without asking the maintainer first.

## 1. Check the helper on real Docker first

No commit. The maintainer's coordinator runs this after asking. It must be done before task 5.

- [x] 1.1 Build a throwaway static musl test program. It writes a tar and zstd stream of a folder to stdout, reads a stream from stdin into a folder with owners, modes and extended attributes, and exits.

  Run it the way D4 describes, with throwaway names, and record each of these in the PR:
  - `docker import` of an empty tar gives a runnable image;
  - the bind-mounted static binary runs with the flags of D4;
  - stdout and stdin arrive intact through `docker run -i` without `-t`, and their throughput on a 2 GiB file;
  - the archive and extract capability sets suffice under AppArmor, including a root-owned 0600 file and an ACL;
  - `docker kill` by name ends a `--rm` helper and its stream;
  - the exit code when the binary is dynamically linked;
  - what `docker start` does when a bind source is missing;
  - the Docker version and image store.

  Done on the maintainer's development host: the results are in the design's Context, and D4 stands.

## 2. Leftovers of the flat layout

Commit: `fix(cli): describe holo docker without core and app folders`

- [x] 2.1 Fix the help line of `holo docker` in `crates/holo/src/main.rs`, and the `core/*` sentence in `openspec/config.yaml`.

  Verify: `holo --help` doesn't say `core/*`.

## 3. The backup_dir preference

Commit: `feat(config): add the backup_dir preference`

- [x] 3.1 Add `backup_dir` to `holo-config/src/key.rs` with its description and default `$HOME/holo-backups`, computed in `lib.rs` like `stacks_dir`, plus an accessor.

  Verify: unit tests for the default, no default without `HOME`, and `HOLO_BACKUP_DIR`. Update the cli.rs test of the default exports.

## 4. The backup lock, and holo update

Commit: `feat(update): refuse to update while a backup or restore runs`

- [x] 4.1 `holo-config`: a public guard over `backup.lock` next to the config file, with `File::try_lock` and `O_CLOEXEC`. It fails with "a backup or restore is running".
- [x] 4.2 `holo-update`: `holo update` takes it for its whole run, and so does the hand-off binary. `--check` doesn't take it.

  Verify: `update.rs` tests that hold the lock: `holo update` fails and installs nothing, `--check` works, and the resumed binary holds the lock during its plugin check.

## 5. First slice: holo backup create --live

Commit: `feat(backup): back up the config and app data`

- [x] 5.1 Add the workspace dependencies `zstd` (feature `zstdmt`) and `ignore`. Allow `BSD-2-Clause` in `deny.toml`.
- [x] 5.2 Create `crates/holo-backup` with `lib.rs` and `proc.rs`. Wire them into `main.rs`:
  - `backup`, with `create` only for now;
  - the hidden `__helper`, dispatched before `Config::load`.

  Move the example plugin named `backup` in `crates/holo/tests/update.rs` and in the README to another name.
- [x] 5.3 `walk.rs` and `archive.rs`, as D5 describes:
  - the `./` member first;
  - GNU headers with PAX `mtime` and extended attributes;
  - parallel walk threads with a read-ahead queue bounded at 64 MiB;
  - one writer;
  - hard links and sparse files;
  - the size check for a changed file;
  - sockets, FIFOs and devices;
  - mount points from the helper's `mountinfo`;
  - the inode-2 check;
  - zstd level 3 with a checksum and the worker split;
  - the result line.
- [x] 5.4 `helper.rs`:
  - make the image;
  - the run flags and capabilities of D4;
  - a stdout hasher thread, writing the 0600 file;
  - the byte check;
  - warnings from stderr;
  - the exit code from task 1.
- [x] 5.5 `manifest.rs`: format 1 with all D7 fields, the UTC time stamp, `.partial` and the final rename with syncs, and the checks on read.
- [x] 5.6 `config_archive.rs`: write `holo.tar.zst` as the user. Leave out the generated `compose.auto*.yml`, skip unreadable files with a warning, and list them in the manifest.
- [x] 5.7 `run.rs` and `apps.rs`, minimal:
  - take the lock;
  - check `backup_dir`;
  - the config archive, then every app with a folder, one at a time, read live;
  - the manifest and the rename;
  - a failed app is deleted, recorded, and gives exit 1.

  This slice always reads live. Task 7 makes the stop the default and adds `--live`.

  Verify:
  - unit tests:
    - archive members and metadata, read back with the `tar` crate: `./` first, modes, exact times, a user extended attribute on a file and a folder, a hard link, a sparse file, a changed size, a socket, a FIFO;
    - the walker's inode-2 and mount-point checks;
    - manifest round trip, a newer format, an invalid name;
    - the time stamp;
    - config archive members;
    - the refused `backup_dir`;
    - when GNU `tar` and `zstd` are installed, they read an archive.
  - e2e tests in a new `crates/holo/tests/backup.rs`, with a fake `docker` that runs the helper for `run` and models `import` and `image inspect`:
    - the exact `docker run` arguments;
    - one `docker import` on the first run;
    - the files and modes of a run;
    - an unreadable stack file skipped;
    - a failed app giving exit 1;
    - a service without data and a backup of one app when two exist;
    - the second-run lock error;
    - the static-binary error;
    - `holo --help` lists `backup` and `restore` and omits `__helper`;
    - `holo plugin add backup …` and `restore` are refused;
    - a `holo-backup` on `PATH` is not run;
    - no token value in output.

## 6. Rules

Commit: `feat(backup): exclude and skip by backup.toml, labels and options`

- [x] 6.1 `holo-docker/src/view.rs`: the public `backup_view` of D1. It resolves quietly, logging only at debug, keeps only `holo.backup.*` labels, binds and volume names, and returns a per-stack `Err` for a stack that doesn't resolve.
- [x] 6.2 `apps.rs`: the coverage warnings and the note about folders without a service.
- [x] 6.3 `rules.rs`:
  - the strict `backup.toml`;
  - labels attributed by bind, with the error for none or several;
  - `--exclude`;
  - `skip`, overridden by an address;
  - excluded folders kept as empty members;
  - the stack that doesn't resolve: a warning, `backup.toml` only, and the manifest flag;
  - all patterns checked before any change.
- [x] 6.4 Addresses for `create`: `name` or `stack/name`, with an unknown address failing before Compose or backup writes, after recovery.

  Verify:
  - unit tests of the merge, the attribution, the strict file, and the gitignore cases: no `/`, a leading and a trailing `/`, `**`, `!`;
  - e2e tests:
    - excludes from all three places;
    - an excluded folder kept empty;
    - a skipped app, and an address that overrides the skip;
    - an unattributable label;
    - a stack that doesn't resolve;
    - an unknown address;
    - the named-volume and outside-bind warnings.

## 7. Stop per app, and cleanup

Commit: `feat(backup): stop the containers that write into an app`

- [x] 7.1 `stops.rs`:
  - the `docker ps` and `docker inspect` format of D3;
  - writable binds, the `stop` label and namespace dependents;
  - mounts of all of `data_dir`;
  - stop, then start, providers first;
  - the journal with the app name, and its recovery that skips missing IDs.
- [x] 7.2 `run.rs` (add `signal-hook` without default features here):
  - the stop per app as the default, one app at a time, and `--live`;
  - the guard;
  - the `signal_hook::iterator` thread that kills the helpers;
  - process groups;
  - exit 130;
  - the sweep of `holo.helper=1` containers;
  - ENOSPC ends the run with `.partial`.

  Verify with e2e tests:
  - the order stop, archive, start;
  - a container labelled `stop: "false"`;
  - a namespace dependent stopped before and started after its provider;
  - a mount of all of `data_dir` warned about and not stopped;
  - containers started after a helper failure and after SIGINT, SIGTERM or SIGHUP, with exit 130 on signals;
  - journal recovery, including a removed ID;
  - the helper sweep;
  - `--live` stops nothing;
  - ENOSPC from `/dev/full` keeps `.partial` and restarts containers.

## 8. Snapshots

Commit: `feat(backup): read apps from one btrfs snapshot`

Before this task, the coordinator runs the btrfs sequence on the test server, with a throwaway subvolume, after asking the maintainer. Done: the results are in the design's Context.

- [x] 8.1 `snapshot.rs`:
  - the checks of D3, with `mountinfo` parsing in a pure function;
  - the snapshot, and the fallback with a note when its command fails;
  - the delete in the guard, with the expected warning shown;
  - the stale sweep;
  - the printed commands when the delete fails;
  - apps on their own subvolume or mount use the stop per app.

  Debug builds read `HOLO_TEST_SNAPSHOT=1`, `HOLO_TEST_MOUNTINFO` and
  `HOLO_TEST_PLACEHOLDER`. The fake btrfs scenarios below pass, including
  stale snapshot removal before planning, failure, dry run and restore.
  Unit tests cover mount parsing and selection. The remaining host
  prerequisites still need direct verification.

  Verify:
  - unit tests of the `mountinfo` parsing and each check;
  - e2e tests with a fake `btrfs`:
    - a snapshot run stops nothing and deletes the snapshot;
    - a failing app still deletes it;
    - a stale snapshot swept;
    - a failed snapshot command falls back;
    - a failed delete exits 1 with the commands;
    - a missing mount option, with its note;
    - an app on its own subvolume is stopped;
    - an inode-2 placeholder fails the app.

## 9. Parallel apps, ls, verify and dry run

Commit: `feat(backup): list, verify and plan backup runs`

- [x] 9.1 Up to 3 helpers at once for snapshot and live runs on hosts with 4 CPUs or more, with the worker split of D5. Step lines name the app.
- [x] 9.2 `verify.rs`: `holo backup ls` on stdout, newest first, with the states; `holo backup verify [<run>]` resolves `latest`, checks hashes and decodes to the end as the user.
- [x] 9.3 `--dry-run` of D3 and D6, with the free space: no snapshot, no stop, no run folder.

  Verify with e2e tests:
  - a parallel live run gives the same archives as a serial one;
  - `ls` with complete, failed and incomplete runs;
  - `verify` names a damaged archive and refuses a newer format;
  - `--dry-run` runs no `stop` and no `btrfs`, and writes no run folder.

## 10. Restore apps

Commit: `feat(restore): restore apps from a run`

- [x] 10.1 `extract.rs`:
  - refuse absolute and `..` members before the `tar` crate sees them;
  - `unpack_in` for contents, with ownership and permissions off;
  - apply file and link metadata as each member is unpacked, then folder metadata deepest first. Apply the `./` member to the new folder last;
  - the owner remap of D9: the recorded UID and GID to the target ones, root and all other owners unchanged;
  - `exchange` with `renameat_with` and `RENAME_EXCHANGE`, then the rename aside, or a plain rename when nothing exists;
  - `remove`.
- [x] 10.2 `restore.rs`:
  - `restore` with `<run>`, addresses, `--apps`, `--discard-old` and `--dry-run`;
  - the checks before any change, including a failed app and a mount point or subvolume root;
  - the stop with namespace dependents, regardless of the label;
  - the journal and guard;
  - the report of stale `.restore-*` and `.replaced-*` folders.

  Verify:
  - unit tests:
    - a round trip in a temporary folder: contents, the top folder's mode, exact times on files and folders, a user extended attribute on a folder, a symbolic link, a hard link and a sparse file; ownership and ACLs only as root;
    - refused absolute and `..` members, with nothing written outside;
    - `exchange` and the plain rename;
    - the owner remap on a parsed member list.
  - e2e tests:
    - one app with the old folder kept and another app and config untouched;
    - `--discard-old`;
    - no folder yet;
    - `--apps` and whole-run restore skipping failed apps;
    - a damaged archive, too little space, an unknown or failed app, a mount point, a partial run and a newer format. Each leaves live data untouched;
    - a failed unpack leaving the live folder;
    - a killed restore recovered with its folders reported;
    - the remap note and helper IDs when the target owner differs, and no remap note when the owner matches;
    - `--dry-run`.

## 11. Restore the config and stacks

Commit: `feat(restore): rebuild the config and stacks on a new host`

- [x] 11.1 `config_archive.rs`:
  - parse the archived config;
  - write `config.toml` and `env.toml` (0600);
  - map stacks by their path relative to the default `stacks_dir`;
  - rewrite `[stacks]`;
  - skip identical files;
  - refuse different ones unless `--overwrite-config` renames them aside;
  - list the host preferences;
  - the `holo docker up` hint;
  - `--config`;
  - the checks use the restored `data_dir`;
  - the target `uid` and `gid` written into the restored config.

  Verify with e2e tests:
  - a new-host restore with another `HOME`, target ID overrides and the restoring user fallback. Check all host preferences and the deployment hint;
  - `--config`;
  - the refusal over a different config, and `--overwrite-config`;
  - a whole restore after same-host data loss with matching config and stacks;
  - `holo backup create` without `HOME` and without `backup_dir`;
  - no token value in output.

## 12. Documentation

Commit: `docs(readme): describe holo backup and holo restore`

- [x] 12.1 README:
  - a backup and restore section: run layout, modes, `backup.toml`, labels, `--exclude`, `.gitignore` syntax and the `!` limit;
  - the snapshot host setup, and that a snapshot holds the state after a power cut;
  - the stop per app and network namespaces;
  - the new-host restore;
  - pruning old runs;
  - `backup_dir` in the preference list;
  - the roadmap keeps upload, scheduling, retention and encryption.

Commit: `docs(agents): describe the holo-backup crate`

- [x] 12.2 AGENTS.md: the crate, its modules, `view.rs`, `crates/holo/tests/backup.rs`, `HOLO_TEST_SNAPSHOT`, and the rule that the helper runs only holo's own static binary.

  Verify: `mise run check` passes.

## 13. Checks

- [x] 13.1 `mise run ci` and `openspec validate --all --strict` pass.
- [ ] 13.2 After asking the maintainer, run release-build checks on the test server with a throwaway app:
  - a stop-per-app round trip with a root-owned 0600 file and an ACL;
  - a namespace dependent;
  - a snapshot run when the mount option is set;
  - backup and restore throughput on a large folder.

  Record them in the PR, apart from local checks.

## Workflow follow-up

- Sync the delta specs and archive the change in the same PR (`openspec archive backup-restore --yes`). Set the Purpose of the new `backup` and `restore` specs.
- Open the PR into `main` with `Closes #17`.
