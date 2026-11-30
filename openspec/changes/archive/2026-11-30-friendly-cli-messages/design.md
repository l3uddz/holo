# Design

## Context

- **Logging setup.** `crates/holo/src/main.rs` sets up logging in `init_logging`, with `tracing_subscriber::fmt()` writing to stderr:
  - colour when stderr is a terminal;
  - timestamps and targets only at debug and trace;
  - the level name (`INFO`, `WARN`, `ERROR`) on every line.
- **Errors.** `main` reports a failed command with `error!("{err:#}")`.
- **Messages.** About 80 `info!` calls in `holo-config`, `holo-docker` and `holo-update` make up the default output. `holo-cloudflare` and `holo-http` log nothing at `info`.
- **Commands holo shows.** `crates/holo-docker/src/exec.rs` runs `docker`:
  - `Cmd::run` lets the child inherit stderr and sends its stdout to holo's stderr. That is how the output of `pull`, `up -d`, `down`, `network create` and `login` reaches the user.
  - `Cmd::output` captures stdout, discards stderr, and never shows either, because `docker compose config` can hold resolved secrets.
- **Other processes.** Plugins (`plugin.rs`), the editor of `holo docker override` and the hand-off of `holo update` run their own processes on the terminal.
- **Dependencies.** The workspace enables the `ansi`, `fmt` and `std` features of `tracing-subscriber`.

See proposal.md for the motivation and the user's choices: the same icons with and without colour, and Docker's output always piped and indented.

## Goals / Non-Goals

**Goals:**

- One place decides how a message looks. Call sites only say what kind of message they log.
- Every user-visible message has a deliberate kind, and the build keeps it that way.
- The output of `docker` stays live and stays on stderr.

**Non-Goals:** see proposal.md. In addition, `Cmd::output` does not change.

## Decisions

### 1. A new crate `holo-log`

`crates/holo-log` owns how messages look. It is a shared concern: the binary sets up logging with it, and `holo-config`, `holo-docker` and `holo-update` use its macros. It depends on `tracing` and `tracing-subscriber` only.

- `holo_log::init(level)` replaces `init_logging` in `main.rs`.
- The macros `step!`, `done!`, `note!` and `detail!` take the same arguments as `info!`. Each expands to `tracing::event!` at level `INFO`, with a field `kind` set to `"step"`, `"done"`, `"note"` or `"detail"`. The crate re-exports `tracing` in a hidden module, so the macros work in any crate.
  - An `info!` with no `kind` renders as a note.
- Warnings and errors keep `warn!` and `error!`. Their level is their kind.

Alternative: a `kind` field written at each call site, such as `info!(kind = "done", …)`. Rejected: a typo in the value would go unnoticed, and the call sites get longer.

Alternative: put the macros in `holo-config`. Rejected: logging is not a host preference.

### 2. The default format

At `info`, `warn` and `error` (the default and `-q`), `init` installs a `tracing_subscriber::fmt` subscriber with its own event formatter. The formatter reads the event's level, its `kind` field and its message, and writes one line:

| Level and kind | Line | Colour of the icon |
| --- | --- | --- |
| `INFO`, `step` | `→ <message>` | cyan |
| `INFO`, `done` | `✓ <message>` | green |
| `INFO`, `note` or no kind | `· <message>` | dim |
| `INFO`, `detail` | `    <message>` | (no icon) |
| `WARN` | `! <message>` | yellow |
| `ERROR` | `✗ <message>` | red |

- Other fields of the event follow the message as ` key=value`, as `fmt` writes them today. holo's messages have none.
- Only the icon is coloured. The formatter writes the few ANSI codes itself, so no colour crate is added.
- At `-v` and `-vv`, `init` keeps today's `fmt` format: timestamps, targets, level names. The `kind` field then shows as `kind="done"`, which helps when debugging.

Each formatting function stays below cognitive complexity 10: a function maps the level and kind to an icon and a colour, and another writes the line.

### 3. The colour rule

`colour = stderr is a terminal && NO_COLOR is unset or empty`, following no-color.org. A pure function takes the two inputs, so a unit test covers all four cases. `init` passes the result both to the new formatter and to `with_ansi` of the detailed format. So `NO_COLOR` now also applies at `-v`.

### 4. Indented, live output of `Cmd::run`

`Cmd::run` gives the child one pipe for both stdout and stderr, from `std::io::pipe()` (stable since Rust 1.87; the workspace's `rust-version` is 1.98). The child's stdout gets a `try_clone` of the write end, and its stderr gets the write end itself. Like today, where both go to the same descriptor, the lines keep the order in which the child wrote them.

- **Order of the steps.**
  1. holo spawns the child, then drops the `Command`, which holds the write ends. Otherwise the read end never sees the end of the pipe.
  2. holo writes `stdin`, as for `docker login`, and closes it. That input is a short token, far below the pipe's buffer, so the write cannot block while the child writes output.
  3. holo copies the pipe to its stderr until the end, then waits for the child.

  No thread is needed.
- **Reading and writing.** `copy_indented(reader, writer)` does the copy:
  - It reads with `read_until(b'\n')`, so non-UTF-8 bytes pass through unchanged.
  - It builds `"    " + line`, adds a newline when the last line has none, and writes the whole line with one `write_all` to `io::stderr()`, so a log line of holo's never lands inside it.
- **When stderr fails.** If writing to stderr fails, for example because it was closed, `copy_indented` keeps reading and drops the lines. The child never blocks on a full pipe, and the command's own result decides success.
- **`-q`.** The output is shown and indented at every level, as it is shown today at every level.
- **Docker's display.** Docker's stderr is no longer a terminal, so `docker compose` prints plain progress lines instead of redrawing in place, and no colours. The user chose this.
- **Secrets.** Nothing new is shown: these commands' output already reached the terminal. `Cmd::output` keeps capturing and hiding.

`copy_indented` lives in `exec.rs`. It is generic over `BufRead` and `Write`, so unit tests feed it bytes.

Alternative: a pseudo-terminal to keep Docker's display. Rejected: a new dependency and platform-specific code for a cosmetic gain.

### 5. Every message picks its kind

Every `info!` call in production code becomes one of the four macros. The rules are:
- **step:** an action that starts, such as `pulling images` or `creating …`;
- **done:** a finished result, such as `stack is up`, `removed image …` or `stored …`;
- **note:** information, a skip, or nothing to do, such as `… is up to date`, `… already …` or `plan: …`;
- **detail:** an item of the list above it, such as the numbered next steps of `holo docker new`. Their leading spaces go.

The DNS step of `holo docker up` and `down` logs lines that `dns_plan.rs` builds as data, each with a level, through one `match` in `dns.rs`. Its `Info` level becomes `Note`, and a new `Done` level marks the line of a deleted record. `dns.rs` maps `Note` to `note!` and `Done` to `done!`. Its other `info` lines, which keep a record or explain why holo does not manage the records, are notes.

`clippy.toml` adds `disallowed-macros = [{ path = "tracing::info", reason = "use holo_log::step!, done!, note! or detail!" }]`. The macros expand to `tracing::event!`, which the rule does not cover. `mise run check` then fails on any new plain `info!`.

### 6. Tests

- **`holo-log` unit tests:**
  - each level and kind gives its line, with and without colour;
  - extra fields follow the message;
  - the colour rule covers all four cases.

  The tests write through a `MakeWriter` into a buffer, with `tracing::subscriber::with_default`.
- **`exec.rs` unit tests:**
  - `copy_indented` indents each line, writes a last line that has no newline, keeps non-UTF-8 bytes, and keeps reading when the writer fails;
  - `Cmd::run` with `sh` as the program keeps the order of lines written to stdout and stderr in turn.
- **End-to-end tests in `crates/holo/tests/cli.rs`:**
  - the plain form of `holo docker up`: `→ pulling images`, then `    Pulled` from the fake `docker`, then `✓ stack is up`, and no line that starts with `INFO`;
  - a warning line starts with `! ` and an error line with `✗ `;
  - the next steps of `holo docker new … --template caddy` are indented details;
  - live output: a fake `docker` prints a line on `pull`, then waits for a file. The test sees the indented line on holo's stderr while `docker` still runs, then creates the file. It reuses the `Running` helper with its timeouts.
- **Existing tests:** tests that look for `WARN` in `images.rs` and `dns.rs` look for lines that start with `! ` instead, so they still fail on a warning.

## Risks / Trade-offs

- [The fake `docker` cannot show how a real `docker compose` prints through a pipe] → Before the merge, a read-only check with `docker compose --dry-run` through a pipe. After the release, a real `holo docker up` on the test server, with the maintainer's go-ahead.

- [A grandchild that keeps a pipe open would make holo wait after the command ended] → `docker` and `docker compose` do not leave such processes. This is accepted.
- [Users lose Docker's in-place progress display and its colours] → The user chose this. A later change can add `--ansi always` if it is missed.
- [Scripts that grep stderr for `WARN` or `ERROR` break] → holo has no users yet. The README describes the icons.
- [A terminal font without `→`, `✓`, `·` or `✗`] → The words carry the meaning. Modern terminals and journald handle UTF-8.

## Migration Plan

None. A rollback is a revert of the change.
