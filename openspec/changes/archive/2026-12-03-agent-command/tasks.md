## 1. Command

- [x] 1.1 Add the `holo-agent` crate with `AgentArgs`, the topic value enum, the overview and the host facts, and wire `holo agent` into the binary.
- [x] 1.2 Move the output of `holo config list` and `holo stack ls` into `write_preferences` and `write_stacks`, and reuse them.

## 2. Texts

- [x] 2.1 Write the overview and the seven topics for agents, each with exact commands and its docs page.
- [x] 2.2 Test that every `holo …` command in the texts parses and names a built-in command.

## 3. Tests, docs and checks

- [x] 3.1 End-to-end tests: the overview with host facts and no secret value, no stack yet, two topics in order, an unknown topic.
- [x] 3.2 Add a docs page on working with an agent, list it in `docs/README.md` and `docs/SUMMARY.md`, and link it from the README.
- [x] 3.3 Run `openspec validate --all --strict` and `mise run ci`.
