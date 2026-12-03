## Why

Two edits of `compose.local.yml` could change the value of a `|` or `>` block scalar (multi-line string) without a word. An edit flag that added a key after a scalar whose last line held only spaces put the key before that line, so the line left the scalar. Removing the last label could remove the line that ended a scalar, and a comment or a line of spaces under it, deeper than the scalar's key, then joined the scalar's value. This change delivers GitHub issues #380 and #381.

## What Changes

- A line of spaces deeper than its block now counts as the last line of that block, so a new key goes after it.
- An unset that removes the line that ended a block scalar refuses when a comment or a line of spaces would then join the scalar. It names the file and the line, never its text, and points to the editor form.

## Capabilities

### Modified Capabilities

- `service-management`: keep the rest of an override file, and files the flags cannot edit.

## Non-goals

- Moving or rewriting the comment for the user.

## Impact

One fixed insert position and one more refusal of the edit flags. No command, option, preference or generated file changes.
