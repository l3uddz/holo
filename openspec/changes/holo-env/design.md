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
- The binary adds `Command::Env(holo_config::EnvArgs)` next to `Config`.

**Alternative:** an `[env]` table in `config.toml`. Rejected:

- `config.toml` holds plain preferences that people copy between hosts or keep with their dotfiles;
- making the whole file mode 0600 would hide that it now holds secrets.

### The `env.toml` file

- **Format:** a flat TOML table of string values, such as `TUNNEL_TOKEN = "…"`.
- **Path:** `<directory of the config file>/env.toml`. With `HOLO_CONFIG=holo.toml`, that is `env.toml` in the current directory, the same rule `config.toml` follows.
- **Saving:** atomically, as `config.toml` is saved. The temporary file is opened with `OpenOptions::mode(0o600)`, so the secret never sits in a file that others can read, and the rename keeps that mode.
- **Loading:** when `mode & 0o077` is not 0, holo warns with the path and `chmod 600 <path>`. It doesn't change the file itself, because the user may have chosen the mode on purpose. All of this is `#[cfg(unix)]`. holo already assumes Unix for `docker` and plugins.

### Errors never show the file's content

The `toml` crate's parse error quotes the line that failed, and that line can hold a secret. So `env.rs` replaces the error with "`<path>`: invalid TOML at line N", working out N from the error's span. These errors name the variable but never its value:

- a value that isn't a string;
- an invalid name;
- an empty value.

### Reading a value

`set NAME VALUE` takes the value from the argument. Without a value:

- **stdin is a terminal** (`std::io::IsTerminal`): holo calls `rpassword::prompt_password("value for NAME: ")`, which reads from the terminal without echoing.
- **otherwise:** holo reads all of stdin and drops one trailing `\n` or `\r\n`. That supports `printf … | holo env set NAME` and multi-line values.

`rpassword` is Apache-2.0, which `deny.toml` allows. Before adding it, check its MSRV against `rust-version` (1.85).

The argument form puts the value in the shell history. The README recommends the prompt for secrets.

### Masking

The value is shown as its first character, eight `*` and its last character. A value of eight characters or fewer shows as eight `*`. Counting characters rather than bytes keeps a multi-byte character whole. The fixed count hides the length. This rule is the maintainer's choice, so a long token can be recognised in `holo env` without being given away.

### Reserved names

The name rule and the reserved list live as constants in `env.rs`, the only place that checks a name:

- **Prefixes:** `HOLO_`, `COMPOSE_`, `DOCKER_`, `BUILDKIT_` and `LC_`.
- **Names:** `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG` and `TERM`.

These would change holo's own preferences, the Compose project name, which `docker` holo talks to, or how processes run. Names are checked:

- when they are stored;
- when the file is loaded, so a hand-edited file can't bypass the rule.

### `.env` conflicts and GHCR order

- **One read of `.env`:** `.env` parsing moves from `ghcr.rs` into `holo-docker/src/dotenv.rs`, unchanged. Its warning about unparsable lines is also unchanged. `Deployment` reads the file once per command and passes the parsed map to both consumers, so that warning appears only once.
- **Conflict warning:** `deploy.rs` warns, on `up` and `config`, for each stored name that the map also contains. It logs only the name and the `.env` path. `down` doesn't warn, so it stays quiet.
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

## Risks / Trade-offs

- **[A value passed as an argument lands in the shell history]** → The prompt and stdin forms exist, and the README uses them for tokens.
- **[`env.toml` is plaintext]** → It has mode 0600 and holo warns when the mode is wider. That is the same protection a `.env` file gets today, and better than the default mode most `.env` files have.
- **[An environment override hides the stored value without notice]** → `holo env list` marks it `(from the environment)`, and `set` and `unset` warn, as `holo config` does for `HOLO_*` overrides.
- **[A stored variable silently changes a stack that already uses the name in `.env`]** → `up` and `config` warn about each such name.
- **[The masked first and last character help guessing]** → Values of eight characters or fewer are fully masked. For longer values, two characters out of many are the trade-off the maintainer chose for recognisability.
- **[A broken `env.toml` stops every command, including `holo env unset`]** → The error names the file and the line, so the user can fix or delete it. This matches how a broken `config.toml` behaves.

## Migration Plan

None needed. Nothing changes until the user stores a variable. The only change in order is for GHCR credentials that are set both in the environment and in `.env`: the environment now wins. holo has no users yet.
