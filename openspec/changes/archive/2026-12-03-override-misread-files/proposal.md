## Why

The line editor of the edit flags misread two kinds of valid `compose.local.yml` and reported success:

- A quoted value that spans lines, whose closing line starts with `#`, looked like a comment. `--label a=1` exited 0 and wrote the label inside the value, so the value changed and the service got no label.
- A UTF-8 byte order mark before `services:`, or an indented top-level map, hid the `services` key. `--unset-label a` exited 0 with "not set", and the label stayed.

This change delivers GitHub issue #384.

## What Changes

- The edit flags refuse a file with a quoted value over several lines, a byte order mark, or an indented top level. Like the other refusals, the error names the file and the line, never its text, and points to the editor form.

## Capabilities

### Modified Capabilities

- `service-management`: files the flags cannot edit.

## Non-goals

- Reading quoted values over several lines, or keeping a byte order mark.

## Impact

Three more refusals of the edit flags. A well-formed quoted value over several lines, which the flags could edit before, now needs the editor form. No command, option, preference or generated file changes.
