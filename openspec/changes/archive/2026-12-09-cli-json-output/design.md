## Context

`serde` (with `derive`) and `serde_json` are already workspace dependencies in `Cargo.toml`. Nine built-in read-only listing/status commands print human-formatted tables or key-value rows to stdout. None of them currently expose a structured JSON output mode.

## Goals / Non-Goals

- **Goals**:
  - Support `--json` on `config list`, `stack ls`, `docker ls`, `docker ps`, `backup ls` (local, `--remote`, `--all`), `backup show`, `system btrfs status`, `system doctor`, and `plugin ls`.
  - Keep stdout strictly valid JSON (pretty-printed, trailing newline) when `--json` is passed, including empty lists (`[]` or `{"runs":[],"total_bytes":0}`), with zero human notes on stdout.
  - Keep `holo env` excluded from `--json` and apply `Config::mask_stored_values` to `backup show --json` exclusion patterns and archive errors so stored secrets never appear in JSON output.
  - Preserve existing exit codes (notably `holo system doctor --json` exits 1 when any check has `status == "fail"`).
  - Keep `holo-tui`'s `palette_covers_the_cli` test passing automatically (each `--json` is a standard `#[arg(long)]` toggle).
- **Non-Goals**:
  - Adding `--json` to mutating commands (`up`, `down`, `create`, `restore`, `rm`, `update`, etc.) or `holo env`.
  - Changing the default text output of any command when `--json` is not passed.

## Decisions

1. **Per-command `#[arg(long)] json: bool` flag** rather than a global flag on `Cli`, so clap rejects `--json` cleanly on commands that do not support it and `holo-tui` forms show it only on supported commands.
2. **Explicit `Serialize` output structs** (snake_case fields) in each command's module:
   - `config list --json`: `[{ "key", "env_var", "value", "source" }]` (`source`: `"file" | "default" | "env" | null`).
   - `stack ls --json`: `[{ "name", "path", "enabled", "missing" }]`.
   - `docker ls --json`: `[{ "stack", "service", "address", "enabled", "stack_enabled", "service_enabled" }]`.
   - `docker ps --json`: `[{ "stack", "service", "address", "container", "state", "status" }]`.
   - `backup ls --json` (local, `--remote`, `--all`): `{ "runs": [{ "name", "place", "state", "apps", "bytes", "modes" }], "total_bytes": u64 }` where `place` is `"local"`, `"remote"`, `"local+remote"`, or `"local+remote(incomplete)"`, and `modes` is a `Vec<String>`.
   - `backup show --json`: `{ "run", "time", "state", "host", "version", "format", "data_dir", "uid", "gid", "stacks", "total_bytes", "archives": [{ "target", "kind", "name", "stack", "status", "mode", "sha256", "size", "bytes_read", "files", "warnings", "rules": [{ "pattern", "source" }], "skipped", "error" }] }` with `pattern` and `error` masked via `config.mask_stored_values`.
   - `system btrfs status --json`: `{ "uuid", "mount_point", "mount_root", "data_dir", "device", "images": [{ "path", "apparent_bytes", "disk_bytes" }], "size_bytes", "unallocated_bytes", "data", "metadata", "system", "reclaim": { "threshold", "dynamic", "periodic" }, "operation", "verdict" }`.
   - `system doctor --json`: `{ "ok": bool, "checks": [{ "name", "status", "detail" }] }`.
   - `plugin ls --json`: `[{ "name", "state", "repo", "version" }]` (`state`: `"installed" | "broken"`).
3. **Empty results in `--json` mode**: commands that log a `note!` when empty in text mode (`docker ps`, `plugin ls`) still print valid JSON (`[]\n`) to stdout when `--json` is passed and skip the empty-list note so scripts receive clean output.
