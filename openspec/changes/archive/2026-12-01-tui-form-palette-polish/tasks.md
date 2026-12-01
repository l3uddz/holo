## 1. Palette and forms

- [x] 1.1 Rank palette matches, hide excluded arguments in the usage line, and replace the about text of `docker override` in `crates/holo-tui/src/palette.rs`. Extend the drift check with the about table. Add unit tests for the order, the usage line and the about text. Commit: `fix(tui): hide excluded arguments and rank palette matches`.

## 2. Docs and checks

- [x] 2.1 Describe the palette order in `docs/tui.md`. Commit: `docs(tui): describe the palette order`.
- [x] 2.2 Run `openspec validate --all --strict` and `mise run ci`.
