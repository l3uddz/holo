## Why

For a block scalar in a list item, such as `- command: |-`, the line editor of the edit flags took the column of the `-` as the scalar's indentation. It read the next keys of the item as text of the scalar and never checked them. When such a key held `TOKEN: |` at the end of a file with no final line end, `--label` succeeded and Compose read `TOKEN` as `demo` plus a line end. This change delivers GitHub issue #390.

## What Changes

- The scalar of a list item ends at the column of the item's key, or at the last `-` when no key follows. The next keys of the item get the same checks as any other line.

## Capabilities

### Modified Capabilities

- `service-management`: files the flags cannot edit.

## Non-goals

- New refusals: the lines the editor now reads meet the existing ones.

## Impact

A file with such a scalar can now meet an existing refusal, as any other file does. No command, option, preference or generated file changes.
