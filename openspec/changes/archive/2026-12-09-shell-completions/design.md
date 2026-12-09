## Architecture

### Module Ownership

- `Cargo.toml` and `crates/holo/Cargo.toml`: add `clap_complete = "4.6.12"` (dual-licensed `MIT OR Apache-2.0`, MSRV 1.85, zero extra features).
- `crates/holo/src/main.rs`: add `Completions { shell: clap_complete::Shell }` to `Command` and generate the completion script from `command_tree()` into an in-memory `Vec<u8>` buffer before writing to stdout (avoiding any panic inside `clap_complete::generate` on broken stdout pipes).
- `crates/holo-tui/src/action.rs`: add `"completions"` to `PANE_COMMANDS`.

### Privacy and Secrets

- `holo completions <shell>` uses only the static `clap::Command` definition and never prints preferences, environment variables, or secrets.
- Hidden commands such as `__helper` stay hidden in generated completion scripts (clap's `hide = true`).

### Complexity

Generating into a `Vec<u8>` and writing with `io::stdout().lock().write_all(&buf)` is a 4-line helper with no `unsafe`, `unwrap`, `expect`, or `panic` outside tests.
