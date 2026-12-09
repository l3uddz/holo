## Why

Operators, scripts, monitoring checks, and coding agents currently have to parse human-formatted tables from `holo`'s read-only listing and status commands (`docker ls`, `docker ps`, `stack ls`, `config list`, `backup ls`, `backup show`, `system btrfs status`, `system doctor`, and `plugin ls`). Adding a `--json` flag to these commands provides stable, machine-readable JSON on stdout without changing default human output.

## What Changes

- Add `--json` to the nine read-only listing and status commands:
  - `holo config list --json`
  - `holo stack ls --json`
  - `holo docker ls --json`
  - `holo docker ps --json`
  - `holo backup ls --json` (local, `--remote`, and `--all`)
  - `holo backup show --json`
  - `holo system btrfs status --json`
  - `holo system doctor --json`
  - `holo plugin ls --json`
- Emit pretty-printed JSON with a trailing newline on stdout while keeping logs and warnings on stderr, preserving exit codes (including exit code 1 when `holo system doctor --json` reports a failing check), and keeping stored `holo env` values masked or absent (`holo env` itself gets no `--json` flag).
- Document `--json` in user documentation (`docs/`) and `openspec/specs/cli/spec.md`, with unit and end-to-end JSON parsing tests.

## Capabilities

### Modified Capabilities

- `cli`: Add `--json` machine-readable stdout output to the nine read-only listing and status commands.

## Impact

- `crates/holo-config/Cargo.toml`, `src/cli.rs`
- `crates/holo-docker/Cargo.toml`, `src/lib.rs`, `src/ops.rs`, `src/stacks.rs`
- `crates/holo-backup/src/{lib.rs,verify.rs,remote.rs,combined.rs,inspect.rs}`
- `crates/holo-system/Cargo.toml`, `src/{lib.rs,btrfs.rs,doctor.rs}`
- `crates/holo-update/Cargo.toml`, `src/{lib.rs,plugin_cli.rs}`
- `crates/holo/tests/{cli.rs,backup.rs,system.rs,update.rs}`
- `docs/{getting-started.md,deploy.md,backup.md,host-setup.md,plugins.md}`, `openspec/specs/cli/spec.md`
