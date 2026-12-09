## Why

Users running `holo` interactively in bash, zsh, fish, elvish, or PowerShell have no built-in way to generate tab-completion scripts for `holo`'s subcommands and flags.

## Issue

There is no GitHub issue for this change.

## What Changes

Add `holo completions <SHELL>`:

- Generates shell completion scripts for `bash`, `elvish`, `fish`, `powershell`, or `zsh` using `clap_complete` and writes the script to stdout.
- Protects `completions` as a built-in command name (plugins cannot shadow it).
- Routes `completions` to the Output pane in `holo tui`.

No `holo config` preferences, `HOLO_*` environment variables, or generated Compose files are added or changed.

## Compatibility

Existing stacks and commands behave the same way. If a user previously had an external `holo-completions` plugin, the built-in `completions` command now takes precedence (as with other new built-ins). No migration note is needed in `docs/upgrade-notes.md`.

## Non-Goals

- Do not automatically install completion files into shell RC files or system directories.
- Do not add dynamic runtime completion callbacks for stack/service names.
