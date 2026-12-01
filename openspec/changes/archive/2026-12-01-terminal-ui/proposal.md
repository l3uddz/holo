# Proposal

## Why

Operators need several commands to see which stack services are enabled and which containers are running. Issue [#30](https://github.com/l3uddz/holo/issues/30) gives them one terminal screen for this work.

## What changes

Add the built-in `holo tui` command. It shows registered stacks, services, container health, routes, and managed templates. It can toggle a service, validate a stack, bring a stack up or down, and check for updates.

The command adds no options, preferences, environment variables, or generated files. Existing stacks deploy the same way through the existing commands.

## Capabilities

- New `terminal-ui` capability for the screen, refreshes, keys, and command output.
- Modified `cli` capability to reserve `tui` as a built-in command.

## Scope

The first version has one screen and acts on one stack at a time. Backup, restore, configuration editing, interactive commands, mouse support, and changes to the refresh interval are outside its scope.

## Impact

The main binary includes the `holo-tui` crate and `ratatui`. The screen reads stack facts through `holo-docker` and runs existing holo commands.
