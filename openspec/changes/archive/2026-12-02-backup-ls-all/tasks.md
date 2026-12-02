## 1. Combined list

- [x] 1.1 Commit as `feat(backup): list local and remote runs together`. Add `--all` to `holo backup ls`, join the lists in `combined.rs`, add unit tests and end-to-end tests in `crates/holo/tests/backup.rs`, update `docs/backup.md` and `AGENTS.md`, and finish with `mise run ci`.
- [x] 1.2 Commit as `feat(backup): show run times and align the run lists`, then `feat(backup): show the age after the run name`. Add the age and aligned columns in `table.rs` to `ls`, `ls --remote` and `ls --all`, update the tests, docs and specs, and finish with `mise run ci`.
