## Context

`list` in `crates/holo-docker/src/lib.rs` prints each service's own state, and `set_enabled` there handles `holo docker enable` and `disable`.

## Decisions

- **`ls`** prints `disabled` when the stack or the service is disabled. The service's own `.disabled` file is unchanged. Enabling the stack brings back each service's own state, and `holo docker ls` then shows it again.
- **Why not a third state:** `ls` answers whether `up` starts a service. Two states keep the fixed-width column and the scripts that read it.
- **`enable` and `disable`** read the stack's state from its root with the same rule as the selection: a regular `.disabled` file.

## Risks / Trade-offs

- `holo docker enable media/plex` can note that the service is already enabled while `ls` shows it as `disabled`. The extra note names the disabled stack, which explains the difference.
- No secret is involved.
