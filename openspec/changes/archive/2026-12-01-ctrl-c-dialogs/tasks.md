## 1. Fix dialog dismissal

- [x] 1.1 Commit `fix(tui): close dialogs with Ctrl-C instead of quitting`. Check dialog dismissal, event kinds, and main screen effects in state tests. Check dialog dismissal through the CLI in a pseudo-terminal.

## 2. Document the keys

- [x] 2.1 Commit `docs(tui): describe Ctrl-C in dialogs`. Check the help overlay and guide against the dismissal and main screen behavior.

## Workflow follow-up

- Sync the terminal UI spec, archive the change, and run `openspec validate --all --strict`. Commit `chore(openspec): archive the ctrl-c dialogs change`.
- Run `mise run ci`.
