# Tasks

## 1. Implementation

- [x] 1.1 `feat(tui): add a command palette and terminal hand-off` derives the forms from the CLI and wires selection, previews, confirmation, and execution.

## 2. Tests and documentation

- [x] 2.1 `test(tui): exercise command forms and terminal routing` checks CLI drift, argument handling, safety rules, keyboard flow, and rendering without a terminal or Docker.
- [x] 2.2 `docs(tui): describe the command palette` updates README and AGENTS.md, then runs `mise run ci` and `openspec validate --all --strict`. Record real-terminal acceptance as open.

## Open manual acceptance

- Open and save an override in the editor with the cursor visible.
- Press Ctrl-C at the hidden env set prompt. Return to the TUI, quit, and check that the shell still echoes input.
- Press Ctrl-Z in the editor and run `fg` to resume it.
- Type keys while a child runs and check that they do not replay when the TUI returns.
