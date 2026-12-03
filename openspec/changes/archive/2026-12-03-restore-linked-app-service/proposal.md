## Why

#371 made a whole restore accept a service whose `compose.yml` is a relative link to a file outside the stack. For a service named `app` or `core`, the restore still failed, also with `--config`, with `<temp>/stacks/0 uses the old core/ and app/ folders`: the old-layout check followed the link in the staged copy and found no `compose.yml`. This change delivers GitHub issue #374.

## What Changes

- A `core` or `app` folder counts as the old layout only when it has no `compose.yml` entry at all. A `compose.yml` link counts as the folder's own, also when its target is missing.
- In a live stack, a `core` or `app` folder whose `compose.yml` link is dangling is no longer refused as the old layout; holo treats it like any other folder, so deploy skips it and backup refuses the dangling link by name.

## Capabilities

### Modified Capabilities

- `stack-selection`: old layout refused.
- `restore`: checks before any change.

## Non-goals

- Changing the refusal of the real old layout (`app/<service>/compose.yml`, or an empty `app/`).

## Impact

No command, option, preference or generated file changes.
