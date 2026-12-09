## Tasks

- [x] 1.1 `feat(cli): add holo completions command` — Add `clap_complete` to `Cargo.toml` and `crates/holo/Cargo.toml`, wire `Command::Completions` in `crates/holo/src/main.rs`, and add unit and end-to-end tests in `crates/holo/tests/cli.rs`.
- [x] 1.2 `feat(tui): route completions to the output pane` — Add `completions` to `PANE_COMMANDS` and unit tests in `crates/holo-tui/src/action.rs`.
- [x] 1.3 `docs(cli): document holo completions` — Update `docs/getting-started.md`, `docs/tui.md`, sync `openspec/specs/cli/spec.md` and `openspec/specs/terminal-ui/spec.md`, and run `openspec validate --all --strict` and `mise run ci`.
