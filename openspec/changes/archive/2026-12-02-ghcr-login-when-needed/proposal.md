## Why

`holo docker up` logs in to ghcr.io for every stack when a `GHCR_TOKEN` is set, even for a stack with no image from ghcr.io. On a host with an `infra` stack and an `apps` stack, `holo docker up` logs `logging in to ghcr.io as ********` twice and runs a login that the infra stack does not need. This change delivers GitHub issue #327.

## What Changes

- `up` logs in to GHCR only when the stack needs it: when a service in the resolved configuration uses an image from `ghcr.io/`, or builds an image. Images set through variables count, because holo reads the resolved configuration.
- Otherwise `up` skips the login and logs the note `no image from ghcr.io; skipping GHCR login`. It does not read the GHCR credentials then, so a token without a known user no longer stops such a stack.
- When holo cannot read the resolved configuration, it logs in as before whenever a token is set.

## Capabilities

### Modified Capabilities

- `stack-deployment`: when `up` logs in to GHCR.
- `cli`: the message-icon scenario names a stack with a ghcr.io image.

## Non-goals

- Logins to other registries.
- Reading Dockerfiles to see which registry a build pulls from. A service that builds an image counts as one that needs the login.
- A `holo config` preference for the check.

## Impact

No command, option, preference or generated file changes. Existing stacks deploy the same way: a stack with ghcr.io images still logs in, and the other stacks pull public images without the login.
