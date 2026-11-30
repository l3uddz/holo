# Tasks

## 1. The format — `feat(cli): start each message with an icon for its kind`

- [x] 1.1 Add the crate `crates/holo-log` (design §1–§3):
  - `init(level)`;
  - the event formatter for the default level and `-q`;
  - the colour rule;
  - the macros `step!`, `done!`, `note!` and `detail!`, with `tracing` re-exported in a hidden module.

  Add it to the workspace members and dependencies, and keep its manifest like the other crates (`publish = false`, workspace lints).
- [x] 1.2 Make `crates/holo/src/main.rs` call `holo_log::init` and remove `init_logging`.
- [x] 1.3 Unit tests in `holo-log`:
  - each level and kind gives its line, with and without colour;
  - extra fields follow the message;
  - all four cases of the colour rule.
- [x] 1.4 Update the end-to-end tests that look for `WARN` (`crates/holo/tests/images.rs`, `crates/holo/tests/dns.rs`) to look for lines that start with `! `. Add tests in `crates/holo/tests/cli.rs`:
  - a warning line starts with `! ` and an error line with `✗ `;
  - no line starts with `INFO`, `WARN` or `ERROR` at the default level;
  - `-v` still shows level names.

Verify: `cargo test -p holo-log` and `cargo test -p holo`.

## 2. Kinds — `feat(cli): give every message a kind`

- [x] 2.1 Replace every `info!` in the production code of `holo-config`, `holo-docker` and `holo-update` with `step!`, `done!`, `note!` or `detail!`, following design §5. Drop the leading spaces of the numbered next steps of `holo docker new`, which become `detail!`. In `dns_plan.rs`, rename the `Info` level to `Note` and add `Done` for a deleted record, and map them in `dns.rs`. Update the unit tests of `dns_plan.rs` that use `Level::Info`.
- [x] 2.2 Add the `disallowed-macros` entry for `tracing::info` to `clippy.toml`.
- [x] 2.3 Update the end-to-end tests whose expected stderr changes, and add tests for the scenarios:
  - "Steps, results and notes": `· GHCR_TOKEN not set; skipping GHCR login`, `→ pulling images`, `✓ stack is up`;
  - "Default level": `✓ configuration is valid`;
  - "Numbered next steps": the caddy template's next steps as indented details.

Verify: `mise run lint` passes, and fails on a plain `info!` added as a trial and then removed. `cargo test --workspace` passes.

## 3. Command output — `feat(docker): indent the output of docker under its step`

- [x] 3.1 In `crates/holo-docker/src/exec.rs`, make `Cmd::run` give the child one pipe for stdout and stderr, and copy it to stderr through `copy_indented`, as design §4 describes:
  - drop the `Command` after the spawn;
  - write and close `stdin`, then copy until the end of the pipe, then wait;
  - keep draining when stderr fails.
- [x] 3.2 Unit tests of `copy_indented`:
  - each line indented;
  - a last line without a newline;
  - non-UTF-8 bytes kept;
  - a failing writer still drains the input;
  - `Cmd::run` with `sh` keeps the order of lines that it writes to stdout and stderr in turn.
- [x] 3.3 End-to-end tests in `crates/holo/tests/cli.rs`:
  - "Output below the step": `→ pulling images`, then `    Pulled`;
  - "Live output": a fake `docker` prints a line on `pull`, then waits for a file. The test sees the indented line on holo's stderr while `docker` runs, then creates the file. Every wait has a timeout.
  - `docker login`'s stdin still arrives (the existing GHCR test);
  - "Quiet": with `-q`, the fake `docker`'s `Pulled` still appears, indented, and no log line does.
- [x] 3.4 Read-only on the development machine, as the maintainer chose: in a throwaway directory with a unique project name, run `docker compose --dry-run pull` and `--dry-run up -d` through a pipe, and check that Docker prints plain lines without `\r` or colour codes. Run no `holo docker up` or `down` there.

Verify: `cargo test -p holo-docker` and `cargo test -p holo --test cli`.

## 4. Documentation — `docs(cli): describe the icons and indented command output`

- [x] 4.1 README "Logging":
  - the icons and their meaning;
  - colour only on a terminal, and `NO_COLOR`;
  - Docker's output indented and live, as plain lines;
  - `-v` keeps timestamps and level names.
- [x] 4.2 AGENTS.md:
  - `crates/holo-log` in the layout;
  - in "Logging and output", the rule to log user-visible messages with `step!`, `done!`, `note!` or `detail!`, with clippy's ban on `info!`.

Verify: `grep -n "INFO" README.md` finds no claim that lines start with a level name at the default level.

## 5. Specs and checks — `docs(openspec): archive friendly-cli-messages`

- [x] 5.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [x] 5.2 `mise run ci` passes, including the msrv and musl builds of the new crate.

## Workflow follow-up

- Open the PR into `main` that delivers #59.
- After the maintainer merges it and says go for a release: on the test server, with the release binary, run `holo docker config` and `holo docker up` for one existing stack. Check by eye that the icons and the indented Docker output look right on a terminal, and that `NO_COLOR=1` removes the colours. Do this only with the maintainer's go-ahead, because `up` changes containers.
