# Spec Delta

## ADDED Requirements

### Requirement: Staging directory cleanup on interrupted restore

When unpacking an app or stopping its containers fails or is interrupted before swap, holo SHALL clean up any root-owned `.restore-*` staging folder it created (even while interrupted) so failed restores leave no leftover staging directories behind. If both the folder exchange and container restart fail, holo SHALL still log the exchange error.

#### Scenario: Interrupted unpack removes root-owned staging folder

- **GIVEN** `holo restore latest plex` is interrupted by Ctrl-C while unpacking into `/opt/.plex.restore-<time>`
- **WHEN** holo finishes cleanup
- **THEN** `/opt/.plex.restore-<time>` is removed by the cleanup helper and `/opt/plex` is unchanged

### Requirement: Atomic config and stack replacement

When replacing an existing config file or stack directory under `--overwrite-config`, holo SHALL swap the staged replacement with the live target atomically (exchanging paths in place when supported, falling back to two-step rename only when unsupported) before moving the old copy to `<path>.replaced-<time>`. If staging aborts, holo SHALL restore writable permissions on read-only staged directories before removing them.

#### Scenario: Interrupted config restore leaves live config intact

- **GIVEN** `--overwrite-config` replaces an existing config file or stack directory
- **WHEN** the staged directory is swapped into place
- **THEN** the target path never disappears between the old copy and the restored copy, and read-only staged folders clean up cleanly on abort
