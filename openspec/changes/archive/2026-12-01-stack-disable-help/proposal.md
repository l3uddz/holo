## Why

`holo stack disable infra` warns that `holo docker up` then no longer starts or updates the host-wide services. The help of `holo stack disable` does not say so, so a user learns it only after disabling (#108).

## What Changes

- `holo stack disable --help` adds one paragraph: disabling `infra` keeps `holo docker up` from starting or updating the host-wide services, which are the tunnel, the proxy and autoheal.
- The short help (`-h`) and the command list keep the one-line description.

**Non-goals:**
- a confirm before disabling `infra`;
- any change to the warning itself.

**Commands, options, preferences and files:** changes only the help text of `holo stack disable`. It adds no option, preference or file.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `stack-selection`: the help of `holo stack disable` names the effect on `infra`.

## Impact

`crates/holo-docker/src/stacks.rs` (doc comment of the `Disable` subcommand) and `crates/holo/tests/cli.rs`.
