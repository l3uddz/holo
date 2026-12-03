## Why

YAML lets a block scalar header such as `|` stand alone on the line after its key, with the body at the column of the `|`. The line editor of the edit flags ended such a scalar at its first body line. At the end of a file with no final line end, `holo docker override web --label a=1` succeeded, and Compose read another service's `TOKEN` as `demo` plus a line end. This change delivers GitHub issue #398.

## What Changes

- The edit flags refuse a block scalar header that has no key or sequence item before it on its line, with `a block scalar that starts on its own line`. Like the other refusals, the error names the file and the line, never its text, and points to the editor form.

## Capabilities

### Modified Capabilities

- `service-management`: files the flags cannot edit.

## Non-goals

- Reading such a scalar, which would need the owning key's column.

## Impact

One more refusal of the edit flags. A line of a plain value over several lines that starts with `|` or `>` is refused too, where holo misread it before. No command, option, preference or generated file changes.
