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

- **Opening it:** `rustix::fs::open` with `O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC` and mode 0600. `rustix` is already a workspace dependency (`holo-docker` uses it), so `holo-config` adds it without a new crate in `Cargo.lock`.
  - A link at that path fails with `ELOOP`. The error names the lock file and says that it must not be a link.
  - holo creates the directory first, as a save does today.
- **Locking it:** the standard library's `File::try_lock` and `File::lock`, which are `flock` on Linux and stable since Rust 1.89; the workspace's `rust-version` is 1.98.
  - If `try_lock` reports the lock as busy, holo logs at `info` `waiting for another holo command to finish changing <config path>`, then calls `File::lock`, which blocks.
  - There is no timeout: the kernel releases a `flock` when its process ends, even on a crash.
- **Releasing it:** when the guard drops, which closes the file. holo never removes the lock file. Removing it would let a second process lock a new file while a third still holds the old one.
- **Readers take no lock.** A rename replaces the file in one step, so a reader sees either the old file or the new one.

Alternative: one lock file per data file (`.config.toml.lock` and `.env.toml.lock`). Rejected: two files for no gain, and `env.toml`'s name is fixed while the config file's is not.

### 2. Changes happen only under the lock

`Config` loses its public `save`, `save_variables`, `set`, `unset`, `set_variable`, `unset_variable`, `add_stack` and `remove_stack`. Two methods take their place:

- `Config::change_file(change)` takes the lock and reads `config.toml` again. It hands `change` a small edit type over the file's values and stacks, with the moved `set`, `unset`, `add_stack` and `remove_stack`. If `change` succeeds, it saves, keeps the new values and stacks in `Config`, and releases the lock. It returns what `change` returns.
- `Config::change_variables(change)` does the same for `env.toml`, with an edit type over the store (`set`, `unset`).

The closures run under the lock, so every check runs on the fresh file. `add_stack` checks the name and the directory name there, which fixes two concurrent `holo stack add --name media`. If `change` fails, holo writes nothing.

Work that may take long stays outside the lock:
- reading the value of `holo env set`, from the terminal or stdin;
- finding and checking the stack directory of `holo stack add`.

The closures only change maps.

The environment overrides (`overrides`, `variable_overrides`) stay as they were loaded. They come from the process environment, not the files.

Alternative: keep `save` and have it merge the in-memory copy into the fresh file. Rejected: it cannot tell a value this command unset from one another command set, and it leaves the check-then-write gap for stack names.

### 3. One safe save for both files

A new module `crates/holo-config/src/save.rs` takes the code of `create_temp`, `write_new` and `write_private` from `env.rs`. It offers `save::replace(path, text, mode)`, where the mode is either private (0600, set explicitly so the umask does not matter) or default (the umask applies, as `config.toml` gets today).

- The temporary file is `.<file name>.<pid>.<n>.tmp`, created with `create_new`, so it never opens an existing file or follows a link. A stale name is skipped, as today.
- The text is written and synced, the file is renamed over the target, and the temporary file is removed when any step fails.
- `file::write` and `env::Store::save` both call it. `env.rs` keeps the `warn_if_readable` check.

### 4. Where the code lives

- `crates/holo-config/src/lock.rs` (new): the lock file path, opening and locking it, and the guard.
- `crates/holo-config/src/save.rs` (new): the safe save.
- `crates/holo-config/src/lib.rs`: `Config::change_file`, `Config::change_variables` and the two edit types. The checks themselves stay where they are: the registration rules in `file.rs`, and the name and value checks in `env.rs`. The edit types call them.
- Callers: `cli.rs` and `env_cli.rs` in `holo-config`, and `stacks.rs` in `holo-docker`.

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
  - `change_file`: a change made by another `Config` after this one loaded is kept, and a failing `change` writes nothing.
- **End-to-end in `crates/holo/tests/cli.rs`:**
  - ten `holo config set` processes started at once, with ten different keys and valid values: every value is stored;
  - ten `holo env set` processes at once, with values on stdin;
  - ten `holo stack add` processes for ten stack directories;
  - two `holo stack add --name media` at once: one fails;
  - `holo env set` and `holo config set` at once;
  - the waiting line: the test holds the lock with `File::lock` on the lock file, starts `holo config set`, sees the `info` line, releases the lock, and the command finishes.

## Risks / Trade-offs

- [A holo command that hangs while it holds the lock blocks later writers] → The lock is held only for a re-read, a map change and a save, never around terminal input or `docker`. Ctrl-C ends the waiting command, and the lock goes with the process that holds it.
- [A network file system without `flock`] → `File::lock` returns an error, which holo reports with the lock file's path. The config directory is local in practice. This is accepted.
- [The lock file is new in the config directory] → It is hidden (dot file), private and empty. The README mentions it.

## Migration Plan

None. Existing files are read and written in the same format, and the first changing command creates the lock file.
