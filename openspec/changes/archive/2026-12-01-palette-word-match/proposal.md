## Why

The palette of `holo tui` keeps an entry whose path holds the typed letters in order, anywhere in the path. So `up` also lists `run a plugin`: its `u` is inside `run`, and its `p` starts `plugin`. #109 ranks such matches last, but they still clutter the list (#117).

## What Changes

- **Letters-in-order matches** start at the start of a word of the path. Each later letter comes later in the same word or starts a later word. Spaces in the query don't count.
- Short forms still work, such as `dup` and `DCUP` for `docker up`, and `CFGLST` for `config list`.
- Substring matches are unchanged, so `up` still lists `backup create`.
- `docs/tui.md` describes the rule.

**Non-goals:**
- a fuzzy score;
- any change to the order of #109.

**Commands, options, preferences and files:** changes `holo tui` only.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `terminal-ui`: the match rule of "Command palette".

## Impact

`crates/holo-tui/src/palette.rs`, `docs/tui.md`.
