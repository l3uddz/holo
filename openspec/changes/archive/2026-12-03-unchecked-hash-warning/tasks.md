## 1. Warn on unchecked hashes

- [x] 1.1 Note `hashes could not be checked` in rclone's messages, return it from a passing check, and warn once per command. The fake rclone can log the notice. Add a unit test and end-to-end tests for a plain and a crypt remote.
- [x] 1.2 Update the spec and `docs/backup.md`, and finish with `mise run ci`.
