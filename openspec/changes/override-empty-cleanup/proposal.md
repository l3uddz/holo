# Proposal

## Why

`holo docker override --unset-label` and `--unset-env` remove the empty `labels` or `environment` key after its last entry, but keep the service with nothing under it. When that was all the file held, a file the user never wrote stays behind (#71). The server check of v0.7.0 left this `core/dockflare/compose.local.yml`:

```yaml
services:
  "dockflare-redis":
```

Compose reads the empty service as null and accepts it, so nothing fails. But the file is clutter, and it hides that the service has no override any more.

## What Changes

- **Empty service removed.** When a removal leaves the service with no line under it, holo removes the service's line too. When that leaves `services` with no line under it, holo removes `services` too. A comment under either one keeps it, and so does any other key.
- **Empty file deleted.** When nothing but blank lines is left in the file, holo deletes the file, and logs `removed <path>: nothing was left in it`. A file with a comment or another key stays, such as one made from the editor's skeleton.
- **Rollback.** When the check after the edit fails, holo puts the deleted file back, as it does for a changed file.
- The hint to run `holo docker up` stays, because the removed entries are still on the deployed containers until the next `up`.

Non-goals:

- Removing an empty service that the user wrote, outside an unset.
- Removing the empty `labels:` or `environment:` key that a user left by hand.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`:
  - "Scope of an unset" removes the empty service, `services`, and the file;
  - a new requirement covers the rollback of a deleted file.

## Impact

- **Code:**
  - `crates/holo-docker/src/local_yaml.rs`: the lines that `unset` removes;
  - `crates/holo-docker/src/overrides.rs`: deleting the file, and putting it back on a rollback.
- **Tests:** unit tests in `local_yaml.rs`, and end-to-end tests in `crates/holo/tests/cli.rs`.
- **Docs:** one line in the README's override section.
- **Issue:** delivers #71.
