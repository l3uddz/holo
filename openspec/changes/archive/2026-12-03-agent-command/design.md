## Context

holo's rules for agents live in each stack repository's hand-written `AGENTS.md`. The docs in `docs/` are written for people, with background. An agent needs short rules and exact commands that match the installed holo.

## Decisions

- Topics are words: `holo agent services overrides`, like `holo docker up <stack>`. They are a clap value enum, so an unknown topic fails with clap's list of topics, and the TUI shows them.
- The texts are Markdown files in `crates/holo-agent/topics/`, built in with `include_str!`. They are written for agents: imperative rules and exact commands. Each topic ends with the docs page for detail. The docs stay the reference for people.
- Drift guard: a test in the binary crate takes every inline code span that starts with `holo ` outside fenced blocks, fills each `<placeholder>`, and parses it with the real `Cli`. It must name a built-in command, not a plugin. A command in a fenced block, such as a pipe into `holo env set`, is not checked.
- Host facts reuse the code of `holo config list` and `holo stack ls` (now `write_preferences` and `write_stacks`), and add only the names of the stored variables. They run no Docker command, so `holo agent` works when Docker is down.
- Output goes to stdout, as a command result, and the command exits 0.

## Risks

- The texts can still say something wrong that parses. Each topic links to its docs page, and a change to documented behaviour must update both, as AGENTS.md says for docs.
