## 1. Marker last

- [x] 1.1 Remove marked runs with `rclone delete --exclude /holo-expiring`, then `rclone purge`, in expiry and in the finish step. The fake rclone gains `delete`, and its failures behave like a backend that deletes file by file.
- [x] 1.2 Update the spec and `docs/backup.md`, and finish with `mise run ci`.
