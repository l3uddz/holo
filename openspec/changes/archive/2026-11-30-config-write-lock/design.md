# Design

## Context

`crates/holo-config` owns both files:
- `config.toml` holds the preferences and the `[stacks]` table. `file.rs` reads, renders and writes it.
- `env.toml` holds the stored variables. `env.rs` (`Store`) reads and writes it.

`holo` loads `Config` once at start-up (`Config::load`), before it runs a command. The writers then change that in-memory copy and save it:
- `holo config set` and `holo config unset` (`cli.rs`) call `Config::set` or `Config::unset`, then `Config::save`;
- `holo env set` and `holo env unset` (`env_cli.rs`) call `Config::set_variable` or `Config::unset_variable`, then `Config::save_variables`. `holo env set` may first ask for the value on the terminal;
- `holo stack add` and `holo stack rm` (`holo-docker/src/stacks.rs`) call `Config::add_stack` or `Config::remove_stack`, then `Config::save`.

Nothing serializes these, so a save writes back a copy that may be old (#23). `file::write` also writes the fixed path `config.toml.tmp` with `fs::write`, which follows a link and is shared by all writers. `env.rs` already writes safely: `create_temp`, `write_new` and `write_private` make a unique `create_new` file with mode 0600, sync it, and rename it.

The requirements are in `specs/`.

## Goals / Non-Goals

**Goals:**

- No change is lost when holo commands change the same files at the same time.
- A command's checks, such as "this stack name is free", hold for the file it writes.
- `config.toml` is saved as safely as `env.toml`.

**Non-Goals:** see proposal.md.

## Decisions

### 1. One lock file per config file

The lock file is `.<config file name>.lock` in the config file's directory. `env.toml` is always in that directory (`env::path_for`), so one lock covers both files. One lock also orders a `holo env set` against a `holo config set`, which costs nothing, since each holds the lock for milliseconds.

- **Its path:** the lock file sits in the config file's parent directory. A relative config path such as `HOLO_CONFIG=holo.toml` has an empty parent, which means the current directory. holo creates no directory for an empty parent, as `file::write` does today. The name is built with `OsString` from the config file's name; a path without a file name is an error.
- **Opening it:** `rustix::fs::open` with `OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC` and `Mode::from_raw_mode(0o600)`. `rustix` is already a workspace dependency (`holo-docker` uses it), so `holo-config` adds it without a new crate in `Cargo.lock`.
  - A link at that path fails with `ELOOP`. The error names the lock file and says that it must not be a link.
  - holo creates the directory first, as a save does today.
- **Locking it:** the standard library's `File::try_lock` and `File::lock`, which are `flock` on Linux and stable since Rust 1.89; the workspace's `rust-version` is 1.98.
  - If `try_lock` reports the lock as busy, holo logs at `info` `waiting for another holo command to finish changing <path>`, with the path of the file this command changes (`config.toml` or `env.toml`), then calls `File::lock`, which blocks.
  - There is no timeout: the kernel releases a `flock` when its process ends, even on a crash.
- **Releasing it:** when the guard drops, which closes the file. holo never removes the lock file. Removing it would let a second process lock a new file while a third still holds the old one.
- **Readers take no lock.** A rename replaces the file in one step, so a reader sees either the old file or the new one.

Alternative: one lock file per data file (`.config.toml.lock` and `.env.toml.lock`). Rejected: two files for no gain, and `env.toml`'s name is fixed while the config file's is not.

### 2. Changes happen only under the lock

The public methods that change `Config` keep their names and now save by themselves: `set`, `unset`, `add_stack`, `remove_stack`, `set_variable` and `unset_variable`. `save` and `save_variables` go away, so no caller can write an old copy. `unset`, `remove_stack` and `unset_variable` return `Result<bool>`, since they may now fail to save.

Each method works in three steps:

1. It checks its input first, without the lock: `Key::validate`, the name and value checks of `env.rs`, and `file::validate_stack`. An invalid argument fails before holo creates a directory or a lock file.
2. It calls one of two private helpers in `lib.rs`:
   - `change_file(change)` takes the lock, reads `config.toml` again, and applies `change` to the fresh `file::Contents`.
   - `change_variables(change)` does the same for `env.toml`. It re-reads the file with a new `env::Store::read`, which does not repeat the permission warning that `Store::load` already gave at start-up.
3. `change` returns whether it changed anything. Only then does the helper save. Either way it keeps the fresh values in `Config` and releases the lock.

So a `holo config unset` of a key that is not set writes nothing, as today. Checks against other entries run on the fresh file under the lock. For example, `add_stack` checks the path, the clash of directory names and the name against the fresh file, in today's order. This fixes two concurrent `holo stack add --name media` for directories with different names.

Work that may take long stays outside the lock:
- reading the value of `holo env set`, from the terminal or stdin;
- finding and checking the stack directory of `holo stack add`.

The changes under the lock only touch maps.

The environment overrides (`overrides`, `variable_overrides`) stay as they were loaded. They come from the process environment, not the files.

Alternative: public `change_file` and `change_variables` with edit types. Rejected: every command makes one change, so closures at every call site add surface without a caller that needs them.

### 3. One safe save for both files

A new module `crates/holo-config/src/save.rs` takes the code of `create_temp`, `write_new` and `write_private` from `env.rs`. It offers `save::replace(path, text, mode)`, where the mode is either private (0600, set explicitly so the umask does not matter) or default (the umask applies, as `config.toml` gets today).

- The temporary file is `.<file name>.<pid>.<n>.tmp`, named with `OsString` from the target's file name, and created with `create_new`, so it never opens an existing file or follows a link. A stale name is skipped, as today. The rename replaces a link at the target with a regular file, so the save never writes through a link.
- The text is written and synced, the file is renamed over the target, and the temporary file is removed when any step fails.
- `file::write` and `env::Store::save` both call it. `env.rs` keeps the `warn_if_readable` check.

### 4. Where the code lives

- `crates/holo-config/src/lock.rs` (new): the lock file path, opening and locking it, and the guard.
- `crates/holo-config/src/save.rs` (new): the safe save.
- `crates/holo-config/src/lib.rs`: the changing methods of `Config` and the private `change_file` and `change_variables`. The checks themselves stay where they are: the registration rules in `file.rs`, and the name and value checks in `env.rs`.
- `crates/holo-config/src/env.rs`: `Store::read`, without the permission warning, beside `Store::load`.
- Callers: `cli.rs` and `env_cli.rs` in `holo-config`, and `stacks.rs` in `holo-docker`. They drop their `save` calls. `cli::run` gets `set` and `unset` helpers, as `env_cli.rs` has, to stay below the complexity limit.

Each function stays below cognitive complexity 10. Errors carry context and never panic. `rustix` is Unix-only, as `holo-docker` already is; holo ships for Linux.

### 5. Secrets

- The lock file holds no data.
- The value of `holo env set` is read before the lock and passed only to the edit type in memory.
- Errors of `change_variables` keep today's rule: they never contain a value.
- The waiting log line names only the config path.

### 6. Tests

- **Unit tests in `holo-config`:**
  - the lock: a second guard waits until the first drops (two threads, each with its own open file); a link at the lock path fails; the lock file has mode 0600 and stays;
  - the save: no file is left after a save or a failed rename; a link at the old `config.toml.tmp` is not followed;
  - the changing methods: a change made by another `Config` after this one loaded is kept; an invalid input creates no lock file; a change that changes nothing writes no file; a relative config path works;
  - existing tests that count the files in the config directory now allow the lock file.
- **End-to-end in `crates/holo/tests/cli.rs`:**
  - ten `holo config set` processes started at once, with ten different keys and valid values: every value is stored;
  - ten `holo env set` processes at once, with values on stdin;
  - ten `holo stack add` processes for ten stack directories;
  - two `holo stack add --name media` at once: one fails;
  - `holo env set` and `holo config set` at once;
  - the waiting line, which also covers "Change made after the command started": the test holds the lock with `File::lock` on the lock file and starts `holo config set hostname`. Once it sees the `info` line, it writes `timezone` to the config file and releases the lock. Then it checks that the command finished and both values are stored;
  - readers do not wait: with the lock held, `holo config get`, `holo env list` and `holo stack ls` finish;
  - reliability: the concurrent tests start their processes while the test holds the lock, so that they really contend. Every wait on a child has a timeout, after which the test kills the child and fails, so a bug cannot hang `cargo test`.

## Risks / Trade-offs

- [A holo command that hangs while it holds the lock blocks later writers] → The lock is held only for a re-read, a map change and a save, never around terminal input or `docker`. Ctrl-C ends the waiting command, and the lock goes with the process that holds it.
- [A network file system without `flock`] → `File::lock` returns an error, which holo reports with the lock file's path. The config directory is local in practice. This is accepted.
- [The lock file is new in the config directory] → It is hidden (dot file), private and empty. The README mentions it.

## Migration Plan

None. Existing files are read and written in the same format, and the first changing command creates the lock file.
