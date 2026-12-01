## Why

When no managed plugins are installed, the output of `holo update` skips from holo to the managed template files. The user cannot see that holo checked for plugins. This change delivers GitHub issue #157.

## What Changes

- Log `· no plugins are installed` once on stderr during the plugin step of `holo update`, including with `--check`.
- Keep the `--check` table for holo, managed plugins, and managed template files.

## Capabilities

### Modified Capabilities

- `updates` adds the output for an empty plugin list.

## Impact

The change is limited to the output of the existing update command and its documentation. Changes to options, preferences, generated files, plugin discovery, and stack deployment are outside the scope.
