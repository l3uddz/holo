## Why

The server check of 0.14.0 found three faults in `holo tui` (#109):

- The `env set` form shows the usage `holo env set <NAME> [VALUE]`, but the form has no value field. holo asks for the value with a hidden prompt in the terminal.
- The `docker override` form shows the command's about text. That text describes the edit flags, which the form leaves out, and the form cuts it off.
- The palette lists matches in the CLI's order, so `up` shows `docker up` after weaker matches.

## What Changes

- **Usage line:** a form's usage line leaves out the arguments that the form excludes.
- **About text:** the `docker override` form says `Edit compose.local.yml in your editor, then validate the stack`.
- **Palette order:** matches come best first. The order is the whole path, then a whole word of the path, the start of the path, the start of a word, any part, and finally letters in order. Equal matches and an empty query keep the CLI's order.

**Non-goals:**
- fuzzy scores beyond these ranks;
- a history of used commands;
- any change to which fields a form shows.

**Commands, options, preferences and files:** changes `holo tui` only. It adds no option, preference or file.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `terminal-ui`: the palette order, and the usage line and about text of a form.

## Impact

`crates/holo-tui/src/palette.rs`, `docs/tui.md`.
