## 1. Stack state and commands

- [x] 1.1 Add the stack state to `stack.rs`: `Stack::is_enabled` and `set_enabled`, with the `.disabled` root marker. Add `holo stack enable` and `disable` to `stacks.rs`, with their messages and the `infra` warning, and the state column in `holo stack ls`. Add unit tests and end-to-end tests in `crates/holo/tests/cli.rs`. Commit: `feat(stack): enable and disable a whole stack`.

## 2. Commands that act on stacks

- [x] 2.1 Teach the `each` loop of `holo docker` the rule for disabled stacks:
  - `up` skips them with no names and refuses them when named, before any stack runs;
  - `config` skips them with no names and notes them when named;
  - `down` runs them;
  - `ls` notes them.

  `holo docker access` refuses a service of a disabled stack. Add end-to-end tests for each case, including `up apps media` running no `docker` command. Commit: `feat(docker): skip disabled stacks on up and config`.

## 3. Docs and checks

- [x] 3.1 Add a short README note to "Several stacks", and the stack marker to the stable list in `AGENTS.md`. Commit: `docs(readme): describe stack enable and disable`.
- [x] 3.2 Run `openspec validate --all --strict` and `mise run ci`.
- [ ] 3.3 After the release, check on the test server with a throwaway stack: disable, `up` skips it, `stack ls`, enable.
