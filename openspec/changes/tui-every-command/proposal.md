# Proposal

## Why

The terminal UI offers five shortcuts today. Issue #97 lets operators reach the other holo commands from the same screen.

## What Changes

- Add a searchable command palette and argument forms built from the CLI.
- Run commands that need prompts, an editor, or direct terminal output in the terminal.
- Ask before commands that can stop containers, remove registrations, or change installed software.
- Keep the existing shortcuts. The CLI options, preferences, and generated files stay the same. Existing stacks deploy the same way.

The palette leaves hidden commands out. Mouse support, history, value completion, concurrent actions, and plugin-specific forms are outside this change. Use the editor for overrides and the CLI for repeated values that contain spaces.

## Capabilities

### New Capabilities

### Modified Capabilities

- `terminal-ui` gains command discovery, argument entry, terminal hand-off, and confirmations.

## Impact

The binary supplies its clap command tree to `holo-tui`. The TUI uses clap for form metadata and adds terminal settings and signal handling for hand-off.
