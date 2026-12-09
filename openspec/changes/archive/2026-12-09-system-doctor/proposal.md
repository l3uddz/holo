## Why

Setting up or troubleshooting a holo host currently requires running several separate checks (Docker daemon, Compose plugin, `config.toml`, `env.toml` permissions, `data_dir`, btrfs status, registered stacks, `rclone`, and integration tokens). A single read-only diagnostic command gives users and agents an immediate health summary.

## Issue

There is no GitHub issue for this change.

## What Changes

Add `holo system doctor`:

- Runs read-only host checks without modifying files, containers, or networks: `docker`, `compose`, `config`, `env`, `data_dir`, `btrfs`, `stacks`, `rclone`, and `credentials`.
- Prints aligned rows `[status, check, detail]` (`ok`, `warn`, `fail`, `skip`) on stdout.
- Exits with code `0` when no check fails (warnings and skips still exit `0`), and code `1` when one or more checks fail.
- Reports credential presence by variable name only; never prints secret values or masked values.
- Routes `system doctor` to the Output pane in `holo tui`.

No `holo config` preferences, `HOLO_*` environment variables, or generated files are added or changed.

## Compatibility

Existing stacks and commands behave the same way. No migration note is needed in `docs/upgrade-notes.md`.

## Non-Goals

- Do not automatically fix issues or modify host files.
- Do not make network requests to GitHub, Cloudflare, Pushover, or backup remotes.
- Do not add `--json` output here (handled in a separate change).
