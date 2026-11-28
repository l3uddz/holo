# Tasks

## 1. The store

- [x] 1.1 Add `crates/holo-config/src/env.rs`, as the `stack-env` spec and design.md describe:
  - find `env.toml` next to the config file, and refuse a config file named `env.toml` there;
  - load it, and warn when its mode lets other users read it;
  - save it through a new temporary file created with `create_new` and mode 0600, then rename;
  - check names against the rule and the reserved list, without repeating the name in errors;
  - replace TOML parse errors with "invalid TOML at line N";
  - refuse empty values, non-string values and NUL characters;
  - mask values, escaping control characters;
  - give the store a `Debug` that shows names and masked values.

  Unit-test each part:
  - the path for an absolute, a bare relative and a nested relative `HOLO_CONFIG`, and the `env.toml` collision;
  - valid, lowercase and reserved names, and an invalid name in the file, with no name in the error;
  - masking a long value, a value of eight characters, a multi-byte value, a one-character value and a value that ends in a line break;
  - mode 0600 after a save under a umask of 0, and a save next to a stale temporary file or a symlinked `env.toml`;
  - the permission warning;
  - no value or line of a broken file appearing in an error;
  - `Debug` output without values. Verify with `cargo test -p holo-config`. Commit: `feat(config): store host-wide variables in env.toml`

- [x] 1.2 Load the store in `Config::load_from`, using the environment lookup it already takes. Make `exports()` return the `HOLO_*` pairs and then each stored variable that has no non-empty value in the environment. Add `holo_config::shown(name, value)`. Unit-test the export order, an environment override, and `shown` for a `HOLO_*` name and another name. Verify with `cargo test -p holo-config`. Commit: `feat(config): export stored variables to child processes`

## 2. The command

- [x] 2.1 Add `crates/holo-config/src/env_cli.rs` with `holo env` (`list`, the default), `get`, `set`, `unset` and `path`, and wire `Command::Env` into `crates/holo/src/main.rs`.
  - `set` without a value prompts without echoing when stdin is a terminal, through `rpassword`, and fails with a hint to use stdin when the prompt cannot open the terminal. Otherwise it reads stdin and drops one trailing line break. Check `rpassword`'s MSRV and licence first, and add it to the workspace dependencies.
  - `set` and `unset` log only the name and the path, and warn when the environment overrides the name.

  Add end-to-end tests in `crates/holo/tests/cli.rs`:
  - `set` with an argument and with stdin, then `get`;
  - the masked `list` output, sorted by name, including the `(from the environment)` mark;
  - `unset` of a stored and of a missing name;
  - `path` next to `HOLO_CONFIG`;
  - an invalid name, a reserved name, an empty value and a NUL character;
  - `set <value> NAME` with swapped arguments, whose error doesn't show the value;
  - a broken `env.toml` that stops `holo config`;
  - the value never appearing on stderr for `set`.

  Add the "Key settings: `holo env`" section to the README, with the prompt form for secrets and a note on `.env`. Verify with `cargo test -p holo --test cli`. Commit: `feat(cli): add holo env to store key settings`

## 3. Using stored variables

- [ ] 3.1 Mask trace output: call `holo_config::shown` in the trace lines of `crates/holo-docker/src/exec.rs` and `crates/holo/src/plugin.rs`. Add end-to-end tests:
  - with `-vv`, `holo docker config` logs `with TUNNEL_TOKEN=a********z`, and a sentinel value appears nowhere in holo's own log lines;
  - `with HOLO_DATA_DIR=/opt` still shows;
  - a plugin sees the stored variable;
  - the fake `docker` receives the stored variable, and the environment's value when one is set.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(docker): pass stored variables and mask them in trace logs`

- [ ] 3.2 Move `.env` parsing from `ghcr.rs` into `crates/holo-docker/src/dotenv.rs`.
  - `up` reads `.env` once, for the GHCR login and the conflict check. `config` reads it only when variables are stored, and only warns when it can't. `down` never reads it.
  - Warn on `up` and `config` about each stored name that `.env` also sets, naming the source `docker compose` uses.
  - Change `Credentials::resolve` to the order environment, then stored variables, then `.env`, each the first non-empty value.
  - Log the GHCR user masked, and add a way to mark a `Cmd` argument as secret, so debug lines and errors show the `-u` value masked.

  Update the GHCR unit tests for the new order, with empty and unset environment values. Add end-to-end tests for:
  - the conflict warning, showing neither value, with and without an environment override;
  - `down` reading no `.env`, and `config` warning when `.env` can't be read;
  - a GHCR token from `holo env` winning over `.env`;
  - a token only in `.env` logging in as before;
  - the masked user in the login log line.

  Update the README's GHCR text, including the note on empty values. Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): read GHCR credentials and warn about .env conflicts`

## 4. Project rules

- [ ] 4.1 Update the compatibility rule in AGENTS.md and the project context in `openspec/config.yaml`: holo adds `HOLO_*` variables and the variables the user stored with `holo env`, and never sets a stack's own variable names otherwise. Add `env.rs`, `env_cli.rs` and `dotenv.rs` to the AGENTS.md layout, and `stack-env` to its capability list. Verify with `openspec validate --all --strict`. Commit: `docs(agents): describe stored variables in the project rules`

## 5. Specs, archive and checks

- [ ] 5.1 Sync the delta specs into `openspec/specs/`: the new `stack-env`, and `cli`, `host-preferences` and `stack-deployment`. Verify with `openspec validate --all --strict`. Commit: `docs(openspec): sync the holo env specs`

- [ ] 5.2 Archive the change with `openspec archive holo-env --yes --skip-specs`, because 5.1 already synced the specs. Check that no change stays active and that `openspec validate --all --strict` passes. Commit: `docs(openspec): archive the holo env change`

- [ ] 5.3 Run `mise run ci` on the final tree and verify that it passes. No commit of its own: tick this box in the archived `tasks.md`, then amend the unpushed archive commit.

## Workflow follow-up

- Push `feat/10-holo-env` and open a pull request into `main` that closes #10. A human reviews and merges it.
- Then start #5, the Dockflare template, which reads its tunnel token and ID from `holo env`.
