## Why

`holo docker ls` prints `enabled` for each enabled service of a disabled stack. Only a note on stderr says that the stack is disabled. `holo docker up` starts none of those services, so stdout gives the wrong answer to a script or a reader. #31 chose to leave stdout unchanged. The server check of 0.12.0 showed that this misleads, so this change reverses that choice (#107).

`holo docker enable` and `disable` have a related fault. For a service of a disabled stack, they say to run `holo docker up <stack>`, which refuses a disabled stack.

## What Changes

- **`holo docker ls`** prints `disabled` for every service of a disabled stack. The note on stderr stays.
- **`holo docker enable` and `disable`**, for a service of a disabled stack:
  - after a change, they say that the stack is disabled and to run `holo stack enable <stack>`, then `holo docker up <stack>`;
  - when nothing changes, they also note that the stack is disabled.
- **`docs/stacks.md`** describes both. It also folds the duplicate `infra` bullet from #108 into the paragraph below it.

**Non-goals:**
- a third state in `ls`, such as `parked`;
- any change to the `.disabled` files themselves;
- the terminal UI, which already dims a disabled stack.

**Commands, options, preferences and files:**
- changes the stdout of `holo docker ls` and the log lines of `holo docker enable` and `disable`;
- adds no option, preference or file.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `stack-selection`: `ls` shows the services of a disabled stack as `disabled`.
- `service-management`: the list rule, and a new requirement for `enable` and `disable` on a disabled stack.

## Impact

`crates/holo-docker/src/lib.rs`, `crates/holo/tests/cli.rs`, `docs/stacks.md`.
