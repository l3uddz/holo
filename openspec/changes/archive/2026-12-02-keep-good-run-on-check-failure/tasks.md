## 1. Keep the good run

- [x] 1.1 Record runs that fail their check before the upload in the remote plan, and leave them out of the healthy runs that set the local cutoff. Add a unit test in `retention.rs` and an end-to-end test with `backup_keep_local` 1.
- [x] 1.2 Stop the check on a signal: check before each archive, and fail the hash read once holo is interrupted. Add a unit test of the hash read.
- [x] 1.3 Update the spec and `docs/backup.md`, and finish with `mise run ci`.
