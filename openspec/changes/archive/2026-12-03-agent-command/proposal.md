## Why

Users ask coding agents to change their holo stacks: add a service, set an override, give it a route, store a secret. Each stack repository needs its own hand-written `AGENTS.md` with holo's rules, and that text goes stale when holo changes. This change delivers GitHub issue #435.

## What Changes

- New built-in command `holo agent`. Without a topic, it prints an overview for a coding agent: what holo is, the layout, the rules, how to find things, the topics, and the facts of this host.
- `holo agent <topic>...` prints one or more topics: `stacks`, `services`, `overrides`, `routes`, `env`, `backup` and `update`. Each gives the exact commands and checks, and links to the docs page.
- The host facts are the holo version, the configuration file, the preferences as `holo config list` prints them, the registered stacks as `holo stack ls` prints them, and only the names of `holo env` variables. Never a value.
- The texts are built into the binary, so they match the installed holo. A test parses every `holo …` command in them with the CLI.
- `agent` becomes a built-in name, so a plugin can no longer use it.

## Capabilities

### New Capabilities

- `agent-guide`: `holo agent` and its topics.

### Modified Capabilities

- `cli`: the list of built-in commands.

## Non-goals

- Writing the instructions into a project folder, such as an `AGENTS.md` or a skill file. A stack repository's own `AGENTS.md` can say "run `holo agent` first".
- Reading Docker or service files for the host facts. The agent runs `holo docker ls` for those.

## Impact

New crate `crates/holo-agent`. `holo_config::write_preferences` and `holo_docker::write_stacks` now hold the output of `holo config list` and `holo stack ls`, so the agent output reuses them. A plugin named `agent` is now shadowed by the built-in command.
