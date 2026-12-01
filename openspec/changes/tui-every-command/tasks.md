# Tasks

## 1. Command metadata and execution policy

- [ ] 1.1 `feat(tui): derive command forms from the CLI` builds the palette, forms, prefill, plugin validation, and action policy. Add CLI drift and form tests.

## 2. Terminal UI

- [ ] 2.1 `feat(tui): run palette commands in the pane or terminal` wires keys, rendering, confirmations, and terminal hand-off. Test the state machine and screen without a terminal or Docker.
- [ ] 2.2 `docs(tui): describe the command palette` updates README and AGENTS.md, then runs `mise run ci` and `openspec validate --all --strict`. Record real-terminal acceptance as open.
