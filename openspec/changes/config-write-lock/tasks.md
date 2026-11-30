# Tasks

## 1. Safe save for config.toml — `fix(config): save config.toml through a new temporary file`

- [ ] 1.1 Add `crates/holo-config/src/save.rs` with the safe save of design §3, moved from `env.rs` (`create_temp`, `write_new`, `write_private`), with a private (0600) and a default mode. Make `env::Store::save` and `file::write` use it.
- [ ] 1.2 Unit tests:
  - no temporary file remains after a save, or after a failed rename (a directory at the target path);
  - a link at the old `config.toml.tmp` is not followed;
  - `env.toml` still gets mode 0600 over stale temporary files and links (the existing test).
- [ ] 1.3 End-to-end test in `crates/holo/tests/cli.rs` for "Link at the old temporary path".

Verify: `cargo test -p holo-config` and `cargo test -p holo --test cli`.

## 2. Lock and change under it — `fix(config): change the config files only under a lock`

- [ ] 2.1 Add `crates/holo-config/src/lock.rs` (design §1):
  - the lock file path from the config path;
  - open it with `rustix` (`O_NOFOLLOW`, mode 0600), creating the directory first;
  - `try_lock`, then the `info` line, then `lock`;
  - a guard that releases the lock on drop.
  Add `rustix.workspace = true` to `crates/holo-config/Cargo.toml`.
- [ ] 2.2 In `lib.rs`, replace `save`, `save_variables`, `set`, `unset`, `set_variable`, `unset_variable`, `add_stack` and `remove_stack` with `Config::change_file` and `Config::change_variables` and their edit types (design §2). Update `cli.rs`, `env_cli.rs` and `holo-docker/src/stacks.rs`. Keep the value prompt of `holo env set` and the stack checks of `holo stack add` outside the lock. Update the unit tests that used the removed methods.
- [ ] 2.3 Unit tests:
  - a second lock waits until the first is released;
  - a link at the lock path fails with an error that names it;
  - the lock file has mode 0600 and stays;
  - a change that another `Config` saved after this one loaded is kept ("Change made after the command started");
  - a failing change writes nothing.
- [ ] 2.4 End-to-end tests in `crates/holo/tests/cli.rs`:
  - "Concurrent preference changes": ten `holo config set` processes with ten keys;
  - "Concurrent stores": ten `holo env set` with values on stdin, and mode 0600;
  - "Store and preference at the same time";
  - "Concurrent registrations": ten `holo stack add`;
  - "Same name at the same time": two `holo stack add --name media`;
  - "Lock file";
  - "Lock file is a link";
  - the waiting `info` line, with the test holding the lock through `File::lock`.

Verify: `cargo test -p holo-config -p holo-docker` and `cargo test -p holo --test cli`; `mise run lint` passes with the complexity limit.

## 3. Documentation — `docs(config): mention the lock file of the config directory`

- [ ] 3.1 README:
  - in "Host preferences: `holo config`", one or two sentences: commands that change `config.toml`, `env.toml` or the stack registry run one at a time, through the lock file `.config.toml.lock` next to the config file, and a waiting command says so;
  - fix any text about `config.toml.tmp`.
- [ ] 3.2 AGENTS.md: `lock.rs` and `save.rs` in the `holo-config` layout.

Verify: `grep -n "config.toml.tmp" README.md AGENTS.md` finds nothing.

## 4. Specs and checks — `docs(openspec): archive config-write-lock`

- [ ] 4.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [ ] 4.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #23.
- After the maintainer merges it and says go for a release: on the test server, with the release binary, run two `holo env set` for a throwaway name at the same time, check that both are kept, then unset them.
