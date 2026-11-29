# Proposal

## Why

Some services need settings that only the user has, such as a Cloudflare tunnel token. Today the only place for them is the stack's `.env` file, so a standard setup means finding and editing files by hand. The Dockflare template (#5) is the first service that needs such settings, so holo needs a command for them first.

This change delivers GitHub issue #10. It blocks #5.

## What Changes

- **New command `holo env`.** It stores key settings for stacks on the host, as `holo config` stores preferences:
  - `holo env` and `holo env list` print each stored variable with a masked value;
  - `holo env set NAME [VALUE]` stores a variable. Without `VALUE`, holo asks for the value without echoing it, or reads it from stdin when stdin is not a terminal;
  - `holo env get NAME` prints one value;
  - `holo env unset NAME` removes a variable;
  - `holo env path` prints the file path.
- **Masked values.** Outside `holo env get`, holo shows a value only masked: its first and last character with eight `*` between them, such as `a********z`. The fixed count hides the length. A value of eight characters or fewer shows as `********`, because its first and last character would give away too much of it.
- **Host-wide names.** Each name exists once on the host and is shared by every stack. A stack can keep its own value in `.env`, as long as neither `holo env` nor holo's environment sets the same name.
- **Name rule.** Names use environment-variable syntax, uppercase: `[A-Z_][A-Z0-9_]*`. holo refuses names that would change how holo, `docker` or the shell behave:
  - the prefixes `HOLO_`, `COMPOSE_`, `DOCKER_`, `BUILDKIT_`, `LC_` and `LD_`;
  - the names `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `TMPDIR`, `LANG`, `TERM`, `BASH_ENV` and `ENV`.
- **Storage.** Values live in a new file, `env.toml`, in the same directory as the config file, with mode 0600. A config file named `env.toml` in that directory is refused.
  - holo warns when it loads the file and other users can read it.
  - Preferences stay in `config.toml`, so that file holds no secrets.
- **Passing variables on.** holo passes each stored variable to every `docker` command and plugin it runs, next to the `HOLO_*` variables, so a Compose file can read `${NAME}`.
  - A non-empty variable of the same name in holo's own environment wins, as it does for `HOLO_*` preferences. So `NAME=value holo docker up` works for one run.
- **The stack's `.env` stays** for extra or advanced settings. A stored variable wins over the same name in `.env`, because Compose prefers the variables it receives over `.env`.
  - `holo docker up` and `holo docker config` warn about each name that is set in both places, and say which source `docker compose` uses, without printing either value. `down` doesn't read `.env`.
- **GHCR login.** `GHCR_TOKEN` and `GHCR_USER` can come from `holo env`. For these two names, holo uses the same order as Compose: the environment, then `holo env`, then the stack's `.env`.
  - Today a non-empty `.env` value wins over the environment, so the order between the environment and `.env` changes.
  - A stack that keeps the token only in its `.env` logs in as before.
- **No secret output.**
  - holo never prints a stored value, except through `holo env get`, and never puts one in a log line or an error.
  - `holo env set` logs the name, never the value. Errors about a name never repeat it, in case a value was typed in its place.
  - The GHCR user is logged masked, because it can now come from `holo env`.
  - holo masks only its own output. The output of `docker` commands that holo streams, such as `up`, passes through as it does today. Plugins receive the full values and are trusted with them.
  - At trace level (`-vv`), the variables passed to a command show their values only for `HOLO_*` names. Every other variable shows its masked value.
- **Docs.**
  - The README gets a "Key settings: `holo env`" section.
  - The compatibility rule in AGENTS.md and the project context in `openspec/config.yaml` change from "holo only adds `HOLO_*` variables" to "holo adds `HOLO_*` variables and the variables the user stored with `holo env`".

## Non-goals

- Per-stack values. A stack that needs its own value keeps using its `.env`.
- Dropping or rewriting `.env` files. holo never writes a stack's `.env`.
- Encrypting `env.toml`. It is protected by file permissions, as `.env` files are today.
- Moving the settings to another host. Backup and restore stay on the roadmap.
- Templates that declare the variables they need. The Dockflare template (#5) names the `holo env set` commands in its error messages instead.

## Capabilities

### New Capabilities

- `stack-env`: the `holo env` command, the stored variables, their name rule, the `env.toml` file and its permissions, and how values are masked.

### Modified Capabilities

- `cli`: `env` becomes a built-in command; plugins also receive the stored variables; trace output masks the value of every variable that is not a `HOLO_*` preference.
- `host-preferences`: holo exports `HOLO_*` variables and the stored variables, not `HOLO_*` variables only.
- `stack-deployment`: GHCR credentials can come from `holo env`, with the new order; `up` and `config` warn about names set both by `holo env` and in the stack's `.env`.

## Impact

- **Commands:** a new `holo env` with `list`, `get`, `set`, `unset` and `path`. `holo config`, `holo docker` and `holo stack` keep their options.
- **Preferences:** none are added or changed, and no `HOLO_*` variable is added.
- **Files:** a new `env.toml` next to the config file. holo writes no new file into stacks.
- **Code:**
  - `holo-config` owns the store, the command and the combined variable list;
  - `holo-docker` reads the stored GHCR values and warns about `.env` conflicts;
  - the binary wires up `holo env`, and its plugin runner masks values at trace level.
- **Dependencies:** a crate for reading a value without echoing it, such as `rpassword`.
- **Existing stacks:** they deploy the same way while `holo env` is empty. holo passes no new variables, and the GHCR login reads the stack's `.env` as before. The only behaviour change is GHCR credentials set both in the environment and in `.env`: the environment now wins. holo has no users yet, so this needs no migration note.
