# Proposal

## Why

`holo config set`, `holo env set`, `holo stack add` and their `unset` and `rm` counterparts each change a file in the same way: they read it, change it in memory, and write it back. Nothing stops two of them from running at the same time. When they do, both read the old file, and the second write drops the first one's change without a word (#23). An agent that runs two `holo env set` commands at once, as one did while setting up the test host, can lose a key setting such as a tunnel token.

`config.toml` has a second problem: every save writes to the same temporary path, `config.toml.tmp`, with a write that follows a link at that path. So two saves at once can mix their text in one file, and a link placed at that path would be followed.

## What Changes

- Every command that changes `config.toml` or `env.toml` takes an exclusive lock first:
  - The lock is an advisory lock on a lock file next to the config file, named `.<config file name>.lock`, for example `.config.toml.lock`.
  - One lock covers both files, because `env.toml` always lives next to the config file.
  - holo creates the lock file with mode 0600 when it is missing, follows no link to it, and never removes it.
- Under the lock, holo reads the file again, applies its one change to what it read, writes the result, and only then releases the lock. A change that another command made after this one started is kept. Concurrent commands run one after another.
- A command checks its change against the file it read under the lock. For example, two `holo stack add` runs that register the same name at once: one succeeds, and the other fails because the name is already registered.
- When another holo command holds the lock, holo logs at `info` that it waits, then waits until the lock is free.
- A change that changes nothing, such as `holo config unset` of a key that is not set, writes no file, as today. An invalid argument fails before holo takes the lock.
- `config.toml` gets the same safe save as `env.toml`:
  - a new temporary file with a unique name, `.config.toml.<pid>.<n>.tmp`, created so that it never opens an existing file or follows a link;
  - written and synced to disk, then renamed over the config file;
  - removed when the save fails.
  `config.toml` keeps its current permissions rule: it is not private, and the umask applies as before.
- Commands that only read the files, such as `holo config get`, `holo env list` and `holo docker up`, take no lock. A rename replaces a file in one step, so they always read either the old file or the new one.

No new command, option or preference. The lock file is a new file next to the config file.

Non-goals:

- Locking `holo docker` deployments against each other.
- Timeouts on the lock, or a way to break a stale lock. The lock is released when the process ends, even on a crash, so it cannot stay stuck.
- Keeping a user's own mode on `config.toml` across a save.
- Locking the managed plugin files of `holo plugin` and `holo update`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: "Safe saves" adds the lock, the read under the lock, and the new temporary file.
- `stack-env`: "File permissions" adds the lock and the read under the lock for `env.toml`.
- `stack-selection`: "Registry storage" says that `holo stack add` and `holo stack rm` save under the same lock, and check their change against the file read under it.

## Impact

- Code: `crates/holo-config`:
  - a new module for the lock;
  - a new module for the safe save, shared by `config.toml` and `env.toml` and moved out of `env.rs`;
  - `Config` saves by re-reading under the lock.
  Callers change in `cli.rs` and `env_cli.rs` of `holo-config`, and in `stacks.rs` of `holo-docker`.
- Dependencies: none. File locks come from the standard library (`File::lock`), which the workspace's `rust-version` supports.
- Tests: unit tests for the lock and the save, and end-to-end tests in `crates/holo/tests/cli.rs` that run ten `holo config set`, ten `holo env set` and ten `holo stack add` at once and check that every change is kept.
- README: one sentence on the lock file next to the config file.
- Existing stacks deploy the same way. Existing config files and env files are read as before; the only new file is the lock file. No migration is needed.
- Issue: delivers #23.
