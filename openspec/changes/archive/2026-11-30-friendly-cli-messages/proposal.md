# Proposal

## Why

At the default level, holo's messages are plain `tracing` lines that start with `INFO`, `WARN` or `ERROR`. A step that starts, a step that finished and a step that was skipped look the same. The output of `docker`, such as that of `pull` and `up -d`, appears in between with no link to the step that ran it. So a run of `holo docker up` reads like a log file, and a user cannot see at a glance what worked and what needs attention (#59). More people will run holo without an agent, so the default output must be easy to read.

## What Changes

- At the default level and with `-q`, each line on stderr starts with an icon for its kind, instead of the level name:

  | Kind | Icon | Example |
  | --- | --- | --- |
  | step | `→` | `→ pulling images` |
  | done | `✓` | `✓ stack is up` |
  | note | `·` | `· GHCR_TOKEN not set; skipping GHCR login` |
  | detail | (none, indented) | `    1. run holo docker up` |
  | warning | `!` | `! keeping the replaced images: …` |
  | error | `✗` | ``✗ `docker compose up -d` failed (exit status: 1)`` |

  The words still carry the meaning; an icon never replaces them.
- holo colours the icon only when stderr is a terminal and `NO_COLOR` is not set to a non-empty value. Otherwise the lines have the same icons and no colour. `-v` and `-vv` also honour `NO_COLOR`.
- The output of each `docker` command that holo shows appears indented by four spaces under the step that ran it. holo reads that output from a pipe and writes each line to stderr as it arrives, so it still streams live. Docker then prints plain lines instead of its in-place progress display, and without its colours.
- `-v` and `-vv` keep today's detailed format, with timestamps, targets and levels. `-q` still shows only warnings and errors.
- stdout does not change. Command results such as `holo docker ls` and `holo config get` keep their exact format.
- No secret appears in a new place. The output of `docker compose config` and other captured output is still never shown. Masking stays as it is.

No command, option, preference or generated file is added, changed or removed. No new dependency.

Existing stacks deploy the same way: the `docker` commands and their arguments do not change. Only what holo prints on stderr changes. Scripts that parse holo's stderr, for example for `WARN`, must look for the new icons. holo has no users yet, so this needs no migration note.

Non-goals:

- Spinners or progress bars of holo's own.
- Keeping Docker's in-place progress display or its colours (for example with `--ansi always`, or a pseudo-terminal).
- Indenting the output of plugins, of `holo docker override`'s editor, or of the new holo that `holo update` hands over to. They keep the terminal as today.
- Grouping or indenting the steps of `--all` under each stack, beyond today's `stack <name>` line.
- Changing the text of messages, other than dropping the leading spaces of numbered "next steps" lines, which become details.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `cli`: "Logging and verbosity" describes the icons, the colour rule, `NO_COLOR`, and the indented live output of the commands holo runs.

## Impact

- Code:
  - a new crate `crates/holo-log` with the formatter and the `step!`, `done!`, `note!` and `detail!` macros;
  - `crates/holo/src/main.rs` sets up logging through it;
  - `crates/holo-docker/src/exec.rs` pipes and indents the output of the commands it shows;
  - every `info!` call in `holo-config`, `holo-docker` and `holo-update` becomes one of the four macros.
- `clippy.toml` disallows `tracing::info`, so every new message picks its kind.
- Dependencies: none new. The formatter uses the `tracing-subscriber` features the workspace already enables, and writes its few colour codes itself.
- Tests: unit tests of the formatter, the colour rule and the indenting. The end-to-end tests check the plain form, and the tests that looked for `WARN` look for the warning icon instead.
- README: the "Logging" section describes the new format. AGENTS.md lists `holo-log` and the rule about the macros.
- Issue: delivers #59.
