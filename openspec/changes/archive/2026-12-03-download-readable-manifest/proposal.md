## Why

`holo backup download latest` picked the newest remote run that had a `manifest.toml` file, without reading it. A manifest cut short made the download fail and leave a `.partial` folder, even when an older readable run existed. A named download of such a run also started before it failed. This change delivers GitHub issue #352.

## What Changes

- `download latest` takes the newest uploaded run whose manifest holo can read, and warns for each newer run it skips.
- A named download reads the manifest first and fails before it creates any folder.

## Capabilities

### Modified Capabilities

- `backup-remote`: download a run.

## Non-goals

- Reading manifests in `holo backup ls --remote`, `ls --all` or the terminal UI, which would cost one `rclone cat` per run.

## Impact

One `rclone cat` per download, more when `latest` skips runs. No command, option, preference or generated file changes.
