## Context

#31 asks for a way to park a whole stack. Fable settled the open questions for the maintainer. The rule is that **a disabled stack blocks deployment only**: `holo docker up` and `holo docker access` don't run it, and every other command treats it like any registered stack.

## Goals / Non-Goals

**Goals:**
- One command parks a stack and one brings it back.
- Each service keeps its own state.

**Non-Goals:** see the proposal.

## Decisions

### D1 State in a root marker

A stack is disabled when its root holds a regular file `.disabled`, the same name as the service marker.

- The registry format, `[stacks] name = "/path"`, and restore's rewrite of that table stay as they are.
- Backup archives every stack file, so the marker travels with the stack.
- A missing folder can't be read, so it counts as enabled. An every-stack `up` then stops there as before.
- `stack.rs` owns the marker: `Stack::is_enabled` and `Stack::set_enabled`, modelled on `Service`.
- `target::Selected::is_enabled` checks the path directly, without opening the stack.

### D2 Commands change only the state

`stacks.rs` adds `Enable { name }` and `Disable { name }`. They:
1. look up the registered path, failing with `target::unknown`;
2. open the stack, which fails for a missing folder or the old layout;
3. set the marker.

Messages:
- `done!`: ``stack `media` disabled; `holo docker up` skips it now; run `holo docker down media` to stop its containers``
- `done!`: ``stack `media` enabled; run `holo docker up media` to start it``
- `note!`: ``stack `media` is already disabled`` and ``stack `media` is already enabled``

Disabling `infra` adds `warn!`: `` `infra` holds the host-wide services; while it is disabled, `holo docker up` does not start or update the tunnel, the proxy or autoheal``.

### D3 What each command does with a disabled stack

The `each` loop in `lib.rs` takes a `Disabled` rule:

| Command | No names | Named |
|---|---|---|
| `up` | skip | refuse before any stack runs |
| `config` | skip | note, then run |
| `down` | run | run |
| `ls` | note, then list | note, then list |

- The skip note is `note!`: ``skipping stack `media`: it is disabled; run `holo stack enable media` to include it``.
- The other note is `note!`: ``stack `media` is disabled; `holo docker up` skips it``.
- The refusal is ``stack `media` is disabled; run `holo stack enable media` first``.
- When the selection holds more than one stack, the `stack <name>` step header shows before the skip note.

### D4 `holo docker access`

After `address::find`, `access.rs` refuses a found stack that is disabled, with the refusal of D3. This runs before `infra::check`, so `--check` refuses too.

### D5 `holo stack ls`

`{state:<9} {name:<width}{path}{missing}`. A missing folder shows `enabled`.

## Risks / Trade-offs

- A stray `.disabled` file in a stack root now disables the stack. No stack has one today.
- `down` with no names stops at a disabled stack that fails, as for any failing stack. Fable accepted this over skipping, which would leave containers running.
