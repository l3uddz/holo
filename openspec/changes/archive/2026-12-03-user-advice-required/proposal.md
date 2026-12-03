## Why

The `user` convention warning of `holo docker config` and `up` said to add `user: "${HOLO_UID}:${HOLO_GID}"`. `uid` and `gid` have no default, and holo exports `HOLO_UID` and `HOLO_GID` only when they are set. Without them, that line resolves to `user: ":"`, holo's check passes, and holo logs `configuration is valid`. `holo docker new --image` and the templates already write a form that stops with the way out. Found in review round 24. This change delivers GitHub issue #458.

## What Changes

- The warning names `user: "${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}"`, from the same constant that `holo docker new --image` writes.
- `docs/services.md` and the `services` agent topic show the same form.

## Capabilities

### Modified Capabilities

- `stack-deployment`: convention warnings.

## Non-goals

- Warning about a service that already has the short form on a host without `uid` or `gid`.

## Impact

Warning text only. The output of `holo docker new --image` and the templates do not change.
