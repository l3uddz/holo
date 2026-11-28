# Design

## Context

See proposal.md for the reasons. The specs in this change give the behaviour.

Today:

- **Preferences** are handled in `holo-config`:
  - `Config::load` reads `config.toml` and takes `HOLO_*` overrides from the environment;
  - `Config::exports()` returns the `HOLO_*` pairs;
  - `holo-docker` hands these pairs to every `docker` command, and the binary hands them to every plugin.
- **Trace logs:** `exec.rs` in `holo-docker` and `plugin.rs` in the binary log each pair as `with NAME=value`.
- **The stack's `.env`:** `ghcr.rs` parses it, but only to resolve `GHCR_TOKEN` and `GHCR_USER`, and a non-empty `.env` value wins over the process environment.
- **Saving:** `file::write` saves `config.toml` atomically, with the default permissions.

## Goals / Non-Goals

**Goals:**

- One list of variables for child processes: the `HOLO_*` preferences, then the stored variables. Every `docker` command and plugin gets the same list.
- Secrets never show in output:
  - not in logs, at any level;
  - not in errors, including TOML parse errors;
  - not in `holo env list`.
- Existing stacks run the same `docker` commands, with the same variables, while `env.toml` is missing.

**Non-Goals:**

- A general secret store, encryption, or a key chain.
- Reading or writing a stack's `.env`, beyond the name check for the conflict warning.

## Decisions

### `holo-config` owns stored variables

The store, the `holo env` command and the combined variable list live in `holo-config`. The crate already loads the host's settings, applies environment overrides and builds the exported list. A new crate would have to repeat all three.

- `src/env.rs`, the store:
  - finds `env.toml` next to the config file;
  - loads and saves it;
  - checks names and the file's permissions;
  - masks values (`mask`).
- `src/env_cli.rs`, the command: `EnvArgs` and `run_env`, in the same style as `cli.rs` for `holo config`.
- `Config`:
  - loads the store in `load_from`, with the environment lookup it already takes, so tests stay deterministic;
  - `exports()` returns the `HOLO_*` pairs first, then each stored variable that has no non-empty value in the environment. Leaving those out is what lets the environment win: the child inherits holo's own variable.
- `holo_config::shown(name, value)` returns the value for a `HOLO_*` name and the masked value for any other name. `exec.rs` and `plugin.rs` call it in their trace lines, so the masking rule lives in one place.
- `Config` derives `Debug` today. The store gets a hand-written `Debug` that prints names and masked values, so a stray `{:?}` cannot leak a value.
- The binary adds `Command::Env(holo_config::EnvArgs)` next to `Config`.

**Alternative:** an `[env]` table in `config.toml`. Rejected:

- `config.toml` holds plain preferences that people copy between hosts or keep with their dotfiles;
- making the whole file mode 0600 would hide that it now holds secrets.

### The `env.toml` file

- **Format:** a flat TOML table of string values, such as `TUNNEL_TOKEN = "…"`.
- **Path:** `<directory of the config file>/env.toml`, from the path as given, without resolving symlinks. With `HOLO_CONFIG=holo.toml`, that is `env.toml` in the current directory, the same rule `config.toml` follows. holo refuses a config path whose file name is `env.toml` in that same directory, so preferences and secrets never share one file.
- **Saving:** atomically, but not through `file::write`, whose fixed `.tmp` name could reopen an old file with a wider mode, or follow a symlink.
  - holo creates a new temporary file in the same directory, named with the process ID and a counter, with `OpenOptions::create_new(true)` and `mode(0o600)`.
  - It then sets the mode to 0600 explicitly, so the umask can't matter, writes the content, and renames the file over `env.toml`.
  - `create_new` fails instead of opening an existing file or a symlink.
  - A symlinked `env.toml` is replaced by a regular file.
- **Loading:** when `mode & 0o077` is not 0, holo warns with the path and `chmod 600 <path>`. It doesn't change the file itself, because the user may have chosen the mode on purpose. All of this is `#[cfg(unix)]`. holo already assumes Unix for `docker` and plugins.

### Errors never show the file's content

The `toml` crate's parse error quotes the line that failed, and that line can hold a secret. So `env.rs` replaces the error with "`<path>`: invalid TOML at line N", working out N from the error's span.

- These errors name the variable but never its value:
  - a value that isn't a string;
  - an empty value;
  - a value with a NUL character, which a process environment cannot carry.
- An invalid name in the file is reported only by the rule it breaks, never by the name, because a hand-edited file can hold a value where a name belongs.
- `holo env set` follows the same rule, so `set <value> NAME` with the arguments swapped never prints the value.
- Clap's own usage errors, such as an unexpected third argument, quote that argument. holo cannot change that without replacing clap's error output. The README's examples keep the value last, or leave it out and use the prompt.

### Reading a value

`set NAME VALUE` takes the value from the argument. Without a value:

- **stdin is a terminal** (`std::io::IsTerminal`): holo calls `rpassword::prompt_password("value for NAME: ")`, which reads from the terminal without echoing. If the prompt cannot open the terminal, holo fails with a hint to pass the value on stdin.
- **otherwise:** holo reads all of stdin and drops one trailing `\n` or `\r\n`. That supports `printf … | holo env set NAME` and multi-line values.

`rpassword` is Apache-2.0, which `deny.toml` allows. Before adding it, check its MSRV against `rust-version` (1.85).

The argument form puts the value in the shell history. The README recommends the prompt for secrets.

### Masking

The value is shown as its first character, eight `*` and its last character. A value of eight characters or fewer shows as eight `*`. Counting characters rather than bytes keeps a multi-byte character whole. The fixed count hides the length. The two shown characters go through `char::escape_debug`, so a line break at either end can't split a `holo env` line. This rule is the maintainer's choice, so a long token can be recognised in `holo env` without being given away.

### Reserved names

The name rule and the reserved list live as constants in `env.rs`, the only place that checks a name:

- **Prefixes:** `HOLO_`, `COMPOSE_`, `DOCKER_`, `BUILDKIT_`, `LC_` and `LD_`.
- **Names:** `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG`, `TERM`, `BASH_ENV` and `ENV`.

The list protects the processes holo starts, `docker` and plugins. Without it, a stored name could change:

- holo's own preferences;
- the Compose project name;
- which Docker daemon holo talks to;
- how the dynamic loader or a shell plugin starts.

It is not a full list of every variable that some program reads. Names are checked:

- when they are stored;
- when the file is loaded, so a hand-edited file can't bypass the rule.

### `.env` conflicts and GHCR order

- **Reading `.env` only where needed:** `.env` parsing moves from `ghcr.rs` into `holo-docker/src/dotenv.rs`, unchanged, and so does its warning about unparsable lines.
  - `up` reads the file once and passes the parsed map to the GHCR login and to the conflict check, so the warning appears once. An unreadable `.env` still fails `up`, as it does today.
  - `config` reads `.env` only when variables are stored, and an unreadable file only warns, because `config` never needed the file before.
  - `down` never reads it.
- **Conflict warning:** for each stored name that the map also contains, holo logs the name, the `.env` path and the source that `docker compose` uses: the environment when it sets the name to a non-empty value, else `holo env`. It never logs a value.
- **Empty values:** for interpolation, Compose treats a variable that is set but empty as set. holo's own rules use the first non-empty value: an empty environment variable neither hides a stored one nor blocks the GHCR fallback to `.env`. So with `GHCR_TOKEN=` in the environment and nothing stored, holo logs in with the `.env` token, while `${GHCR_TOKEN}` in a Compose file resolves to empty. This only matters for an exported empty variable, and the README states it.
- **GHCR order:** `Credentials::resolve` takes the parsed map and a lookup for the environment and the stored variables. It takes the first non-empty value from:
  1. the process environment;
  2. the stored variables (read from the exported list);
  3. `.env`.

  This is the order Compose itself applies to `${GHCR_TOKEN}`.

### Secrets in logs

- `holo env set` and `holo env unset` log only the name and the path.
- `holo env list` prints masked values. `holo env get` is the only output with a full value, and it goes to stdout.
- Trace lines go through `shown`.
- The existing rule stays: holo never prints `docker compose config` output.
- The GHCR user may now come from `holo env`, so `login` logs it masked. `Cmd` gets a way to mark an argument as secret, and the command text in debug lines and errors shows that argument masked.
- **Out of holo's control:**
  - `docker` commands that holo streams, such as `pull`, `up`, `down` and `login`, write to the terminal directly, as they would when run by hand. holo can't filter that output without hiding Compose's progress.
  - Plugins receive the full values and are trusted with them, as they are trusted with the user's whole environment.

## Risks / Trade-offs

- **[A value passed as an argument lands in the shell history]** → The prompt and stdin forms exist, and the README uses them for tokens.
- **[`env.toml` is plaintext]** → It has mode 0600 and holo warns when the mode is wider. That is the same protection a `.env` file gets today, and better than the default mode most `.env` files have.
- **[An environment override hides the stored value without notice]** → `holo env list` marks it `(from the environment)`, and `set` and `unset` warn, as `holo config` does for `HOLO_*` overrides.
- **[A stored variable silently changes a stack that already uses the name in `.env`]** → `up` and `config` warn about each such name.
- **[The masked first and last character help guessing]** → Values of eight characters or fewer are fully masked. For longer values, two characters out of many are the trade-off the maintainer chose for recognisability.
- **[A broken `env.toml` stops every command, including `holo env unset`]** → The error names the file and the line, so the user can fix or delete it. This matches how a broken `config.toml` behaves.
- **[Two `holo env set` calls at once can lose one update]** → Each call reads, changes and renames the whole file, so the last rename wins. `config.toml` has the same race today. A file lock would need a new dependency or a newer Rust than the MSRV, for a case where one person runs two commands at the same moment. It is left out.
- **[`docker` output can show a resolved value]** → For example, Compose may quote a value in an error. holo passes `docker` output through as it does today for values from `.env`. It masks only its own lines.
- **[Clap usage errors quote unexpected arguments]** → The README shows the prompt form for secrets, which never puts a value in the arguments.

## Migration Plan

None needed. Nothing changes until the user stores a variable. The only change in order is for GHCR credentials that are set both in the environment and in `.env`: the environment now wins. holo has no users yet.
