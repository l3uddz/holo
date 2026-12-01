# Proposal

## Why

Issue #149 covers a gap in Compose file generation. If holo stops while Compose lists services, the generated labels file is already gone.

## What Changes

- Keep `.compose.auto.labels.yml` on disk while `holo docker config`, `up` and `down` list services.
- Leave that file out of both listing attempts. Replace it atomically when the list has services. Remove it when the list has no services or the listing fails.

## Capabilities

### New Capabilities

### Modified Capabilities

- `compose-generation` keeps the old labels file in place during service listing.

## Impact

Existing stacks need no migration. Command syntax, preferences and ingress generation are outside this change.
