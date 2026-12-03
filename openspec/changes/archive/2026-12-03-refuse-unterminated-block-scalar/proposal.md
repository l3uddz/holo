## Why

When `compose.local.yml` ended inside a `|` or `>` block scalar with no final line end, an edit flag that appended lines, such as `--label`, succeeded but changed that value from `demo` to `demo\n`: holo adds a line end to the last line before it appends, and YAML clip chomping keeps it. The flags already refuse a `|+` scalar for the same kind of reason. This change delivers GitHub issue #377.

## What Changes

- An edit flag refuses to append at the end of such a file, names the file and the last line, and points to the editor form. A `|-` or `>-` scalar, a replace, an unset, an insert earlier in the file, and a file with its final line end stay allowed.

## Capabilities

### Modified Capabilities

- `service-management`: files the flags cannot edit.

## Non-goals

- Rewriting the scalar, or adding the line end for the user.

## Impact

One more refusal of the edit flags; nothing that works today and keeps every value changes. No command, option, preference or generated file changes.
