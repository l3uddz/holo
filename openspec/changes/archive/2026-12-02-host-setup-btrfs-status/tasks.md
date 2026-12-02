## 1. Status command

- [x] 1.1 Commit as `refactor(system): move the mountinfo parser into a holo-system crate`. Add the crate, move the parser from `holo-backup/src/walk.rs` with its tests, add the mount's root, type and source, and keep backup behaviour unchanged.
- [x] 1.2 Commit as `feat(system): add holo system btrfs status`. Read sysfs and mountinfo, print the report, wire `holo system` into the binary, add unit tests and end-to-end tests with a fake sysfs tree, update the `cli` spec, AGENTS.md and the README.

## 2. Host setup guide

- [x] 2.1 Commit as `docs(system): add a host setup guide`. Add `docs/host-setup.md`, list it in `docs/README.md` and `docs/SUMMARY.md`, point the snapshot setup in `docs/backup.md` to it, and finish with `mise run ci`.
