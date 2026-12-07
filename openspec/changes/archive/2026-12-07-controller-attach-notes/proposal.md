# Proposal: show controller attach and detach in `up` output

## Why

`holo docker up` connects ingress controllers (cloudflared or Caddy) to stack networks with `docker network connect`, and disconnects them from the networks of stacks that are no longer registered. These actions log only at debug level, so a normal `up` prints nothing about them. During the 0.22.1 rollout, the only way to see them was `docker inspect`. The lines also named the container by its ID, which says less than its name.

This change delivers issue #502.

## What Changes

- After each successful `docker network connect`, `holo docker up` logs a note: `attached <kind> controller <name> to <network>`.
- After each successful `docker network disconnect`, it logs a note: `detached <kind> controller <name> from <network>`.
- Holo lists controllers by name (`{{.Names}}`) instead of ID, and passes the name to `docker network connect` and `docker network disconnect`. The warnings for a failed connect or disconnect name the container the same way.

## Capabilities

### Modified Capabilities

- `stack-deployment`: the controller listing format, the attach and detach notes.

## Impact

- `crates/holo-docker/src/deploy.rs`.
- Tests in `crates/holo/tests/cli.rs`.
- Docs: `docs/deploy.md` and `docs/routes.md`.

## Non-goals

- Changing when holo attaches or detaches a controller.
