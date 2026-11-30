# Tasks

## 1. Safe save for config.toml — `fix(config): save config.toml through a new temporary file`

- [x] 1.1 Add `crates/holo-config/src/save.rs` with the safe save of design §3, moved from `env.rs` (`create_temp`, `write_new`, `write_private`, and the temporary-name counter), with a private (0600) and a default mode. Name the temporary file from the target's file name with `OsString`, and skip an empty parent directory. Make `env::Store::save` and `file::write` use it.
- [x] 1.2 Unit tests:
  - no temporary file remains after a save, or after a failed rename (a directory at the target path);
  - a link at the old `config.toml.tmp` is not followed;
  - a link at `config.toml` is replaced by a regular file, and its target is unchanged;
  - a relative target path (`holo.toml`) saves in the current directory;
  - `env.toml` still gets mode 0600 over stale temporary files and links (the existing test).
- [x] 1.3 End-to-end tests in `crates/holo/tests/cli.rs` for "Config file is a link" and "Link at the old temporary path".

Verify: `cargo test -p holo-config` and `cargo test -p holo --test cli`.

## 2. Lock and change under it — `fix(config): change the config files only under a lock`

- [x] 2.1 Add `crates/holo-config/src/lock.rs` (design §1):
  - the lock file path from the config path;
  - open it with `rustix` (`OFlags::NOFOLLOW`, mode 0600), creating a non-empty parent directory first;
  - `try_lock`, then the `info` line naming the file being changed, then `lock`;
  - a guard that releases the lock on drop.
  Add `rustix.workspace = true` to `crates/holo-config/Cargo.toml`.
- [x] 2.2 In `lib.rs`, make the changing methods save under the lock through private `change_file` and `change_variables` (design §2):
  - remove `save` and `save_variables`;
  - `unset`, `remove_stack` and `unset_variable` return `Result<bool>`;
  - check input before the lock;
  - save only when something changed;
  - add `env::Store::read`;
  - in `add_stack`, run today's checks of the path, the directory name and the name against the file read under the lock.
  Update `cli.rs` (with `set` and `unset` helpers), `env_cli.rs` and `holo-docker/src/stacks.rs`. Keep the value prompt of `holo env set` and the stack checks of `holo stack add` outside the lock. Update the unit tests that called `save` or count the files in the config directory.
- [x] 2.3 Unit tests:
  - a second lock waits until the first is released;
  - a link at the lock path fails with an error that names it;
  - the lock file has mode 0600 and stays;
  - a change that another `Config` saved after this one loaded is kept;
  - an invalid input creates no lock file and writes nothing;
  - a change that changes nothing writes no file ("Nothing to change");
  - re-reading `env.toml` under the lock warns about its permissions only once per command.
- [x] 2.4 End-to-end tests in `crates/holo/tests/cli.rs`:
  - "Concurrent preference changes": ten `holo config set` processes with ten keys;
  - "Concurrent stores": ten `holo env set` with values on stdin, and mode 0600;
  - "Store and preference at the same time";
  - "Concurrent registrations": ten `holo stack add`;
  - "Same name at the same time": two `holo stack add --name media`;
  - "Lock file";
  - "Lock file is a link";
  - "Waiting for the lock" together with "Change made after the command started", as design §6 describes;
  - "Readers do not wait".
  The concurrent tests start all processes while the test holds the lock, and every wait on a child has a timeout after which the test kills it and fails. Give the two `--name media` stacks different directory names.

Verify: `cargo test -p holo-config -p holo-docker` and `cargo test -p holo --test cli`; `mise run lint` passes with the complexity limit.

## 3. Documentation — `docs(config): mention the lock file of the config directory`

- [x] 3.1 README:
  - in "Host preferences: `holo config`", one or two sentences: commands that change `config.toml`, `env.toml` or the stack registry run one at a time, through the lock file `.config.toml.lock` next to the config file, and a waiting command says so;
  - fix any text about `config.toml.tmp`.
- [x] 3.2 AGENTS.md: `lock.rs` and `save.rs` in the `holo-config` layout.

Verify: `grep -n "config.toml.tmp" README.md AGENTS.md` finds nothing.

## 4. Specs and checks — `docs(openspec): archive config-write-lock`

- [x] 4.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [x] 4.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #23.
- After the maintainer merges it and says go for a release: on the test server, with the release binary, run two `holo env set` for a throwaway name at the same time, check that both are kept, then unset them.
