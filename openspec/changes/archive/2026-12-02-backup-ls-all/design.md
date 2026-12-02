## Context

`holo backup ls` reads `backup_dir`. `holo backup ls --remote` lists the host folder on the backup remote with rclone. Both print their own line format and a `total` line.

## Decisions

- The new module `combined.rs` in `holo-backup` joins the two lists by run name. A local `<run>.partial` folder joins the remote run `<run>`, because a download in progress has that name.
- A run with a local copy keeps the fields of `holo backup ls`, so after the time and name its line shows the local state, app count, size and modes. The place follows the name: `local`, `local+remote`, or `local+remote(incomplete)` when the remote folder has no manifest. A run only on the remote shows `remote`, its remote state, `-` for the app count, its size, and `-` for the modes.
- The size of a line is the local size when there is a local copy, else the remote size. The `total` line sums the sizes of the lines, as in the other lists.
- If the remote cannot be listed, holo warns as `--remote` does, prints nothing on stdout and exits with 1. A list of only the local runs would show uploaded runs as local only.
- holo warns about an unreadable local run and leaves its local copy out, as `holo backup ls` does.
- The command takes no backup lock, as `--remote` does, and runs rclone under the same interrupt handling.

- The new module `table.rs` in `holo-backup` formats the time column and pads the columns for all three lists. `manifest.rs` turns a run name back into seconds, the inverse of the name it writes. The time stays in UTC, because holo has no time zone data.

## Risks

- Scripts that split the lines on two spaces break, because the columns are now padded. holo's own commands do not read this output.
