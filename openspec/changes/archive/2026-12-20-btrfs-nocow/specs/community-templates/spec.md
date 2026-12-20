# Spec Delta: community-templates

## ADDED Requirements

### Requirement: Validate holo.btrfs.nocow in template checks

During `holo docker templates check`, holo SHALL validate `holo.btrfs.nocow` in map and list label forms. Each non-empty entry (unless empty or `none`) SHALL be an absolute path without `..` or NUL, and each literal path without `$` SHALL resolve across all `volumes` and `tmpfs` mounts to a writable bind under `${HOLO_DATA_DIR}/`. Invalid or shadowed entries SHALL exit 1 without echoing raw values.

#### Scenario: Valid map or list holo.btrfs.nocow passes template check

- **GIVEN** a template binds `${HOLO_DATA_DIR}/[[ name ]]/config` to `/config` and sets `holo.btrfs.nocow` as either a map key or a list item (`- holo.btrfs.nocow=/config/Library/Databases`)
- **WHEN** an author runs `holo docker templates check` on the templates folder
- **THEN** holo reports the template as valid and exits with 0

#### Scenario: Invalid, unmapped, or shadowed holo.btrfs.nocow fails template check

- **GIVEN** a template sets `holo.btrfs.nocow` to a relative path `db`, a path with `..`, `/unmounted/db`, or `/config/cache/db` shadowed by a `tmpfs` or read-only bind at `/config/cache`
- **WHEN** an author runs `holo docker templates check` on the templates folder
- **THEN** holo fails with exit code 1 naming the template, service, and line number
