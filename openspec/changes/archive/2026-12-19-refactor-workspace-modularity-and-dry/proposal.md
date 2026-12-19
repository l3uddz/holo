# Proposal

## Why

After fixing the behavioral bugs in the preceding three changes, several structural, modularity, DRY, and workspace-hygiene issues remain that add cognitive load, duplicate OS/HTTP primitives, and couple unrelated crates:
- `crates/holo-docker` has grown to 43 files (~23.6k LOC) and 20 dependencies spanning seven subsystems; 9 dependencies exist solely for templates and `holo-cloudflare` only for DNS, yet `holo-backup` and `holo-update` depend on all of `holo-docker`.
- Seven production files exceed 700–1,186 lines and mix three to four distinct concerns (`deploy.rs`, `state.rs`, `run.rs`, `local_yaml.rs`, `questions.rs`, `screen.rs`, `guidance.rs`, plus `stacks.rs` at 1,011 total lines).
- Shared OS and HTTP primitives are duplicated across crates: `FileLock` RAII with `Drop::unlock()`, temp-file counter/naming across `holo-sys/src/{fs,lock,dir}.rs`, XDG base-directory resolution across four crates, `exit_code(ExitStatus)` between `holo` and `holo-docker`, debug test-origin wiring across `holo-cloudflare`/`holo-release`/`holo-backup`, and verified release downloads between `holo-update` and `holo-docker`.
- Minor workspace and idiom debt remains: `crossterm` is pinned outside `[workspace.dependencies]` with mixed imports, `holo-config` still re-exports `holo_sys::fs::{parent_dir, sync_dir}`, `holo_sys::fs::next_temp_counter` and `holo_cloudflare::PERMISSIONS` are over-exported, and several functions carry awkward `cognitive_complexity <= 9` workarounds (`main.rs::run_with_config`, `override_request`, `address::one`, `Disabled::skips`, `ingress::Wiring`).

There is no GitHub issue for this change. This change builds on `harden-security-and-data-safety`, `harden-signals-locking-and-tui`, and `fix-correctness-and-edge-cases`.

## What Changes

- **Split `holo-docker` along an acyclic 3-tier crate boundary**:
  - Extract a lean, non-CLI `holo-docker-core` crate (`files`, `interrupt`, `exec` with `exec::Runner`, `lock`, `socket`, `dotenv`, `stack` including `INFRA_STACK`, `ingress_kind`, `target`, `address`, `registry`, `compose` including `resolved_for_backup`, and `view`) so `holo-backup` depends only on `holo-docker-core` and drops `holo-docker`, `holo-templates`, `holo-cloudflare`, `holo-release`, and `holo-agent`.
  - Extract a non-CLI `holo-templates` crate (built-in `templates/`, `scaffold`, `managed`, `infra`, `repos`, `questions`, `render`, `template_check`, `template_folder`, `community`, `upgrade`, `upgrade_repo`) depending only on `holo-docker-core` and `holo-release`, so `holo-update` depends on `holo-templates` and drops `holo-docker` and `holo-cloudflare`.
  - Keep `labels`, `networks`, `ingress`, `overview`, `deploy/`, `dns`, `ops`, `overrides/`, `local_yaml/`, `stacks` CLI, and `lib.rs` in `holo-docker` (avoiding cycles with `managed`/`scaffold`), and keep `write_stacks`, `write_stacks_json`, `is_stack_enabled`, and `STACK_DISABLED_MARKER` in `holo-config` so `holo-agent` and `holo-system` stay decoupled from Docker crates. Drop legacy `holo_config::{parent_dir, sync_dir}` re-exports in favor of calling `holo_sys::fs` directly.
- **Decompose monolithic source files into cohesive directory modules**:
  - Split `deploy.rs`, `local_yaml.rs`, `questions.rs`, `overrides.rs`, `guidance.rs`, `holo-backup/src/run.rs`, `holo-tui/src/state.rs`, and `holo-tui/src/screen.rs` into focused submodules.
- **Consolidate duplicated OS/HTTP primitives into `holo-sys`, `holo-http`, and `holo-release`**:
  - Unify `FileLock` RAII (with `Drop::unlock()` against fork/exec fd inheritance), bounded temp-file creation, XDG base-directory resolution (`config_home`, `data_home`, `state_home`), and `process::exit_code(ExitStatus)` in `holo-sys` (keeping `holo-sys` strictly to OS-level primitives; `git` and `ask` stay in their domain crates).
  - Add `holo_http::api_origin` for debug-only loopback overrides (shared by `holo-cloudflare`, `holo-release`, and `holo-backup/src/notify.rs`), and add `holo_release::Client::download_verified` (shared by `holo-update` and `holo-templates`).
  - Share a small `exec::Runner<'a>` helper inside `holo-docker-core` to eliminate four duplicated `Cmd` wrappers.
- **Clean up workspace manifests, visibility, docs, and Rust idioms**:
  - Move `crossterm` (with explicit `"events"` and `"use-dev-tty"` features) into `[workspace.dependencies]`, import `crossterm::` consistently in `holo-tui`, and remove the partial `rustix` feature override in `crates/holo-tui/Cargo.toml`.
  - Gate `holo_sys::fs::next_temp_counter` behind `feature = "test-hooks"`, restrict `holo_cloudflare::PERMISSIONS` to `pub(crate)`, and fix stale doc comments (`holo-sys/src/fs.rs`, `holo-config/src/cli.rs`).
  - Remove complexity-lint workarounds and illegal-state structs: eliminate `main.rs::run_with_config`'s dead arm, wrap `DockerCommand::Override(overrides::OverrideArgs)`, return `Result<Lookup>` directly from `address::one`, separate logging from `Disabled::skips`, replace `ingress::Wiring`'s mutually exclusive `extra_labels`/`route` pair with `WiringLabels`, and eliminate redundant `String` allocations in `managed::has_body_of`.
  - Update `AGENTS.md`, `README.md`, and `.coderabbit.yaml` for the moved template and crate paths.

No command, option, preference (`holo config` key or `HOLO_*` variable), generated file, or observable behavior is added, changed, or removed. Existing stacks deploy identically. No migration note is needed.

### Non-goals

- Changing any CLI output, log lines, exit codes, error semantics, TUI layout, or backup/template file formats (all behavioral fixes belong in the preceding three changes).
- Introducing new CLI commands, preferences, or external dependencies.
- Decoupling `holo-tui` from `holo-docker` / `holo-update` (the TUI needs `overview` and `holo_update::is_plugin_name` for its command palette).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. This is a behavior-preserving internal refactor (`skip_specs: true` in `.openspec.yaml`).

## Impact

- New internal workspace crates: `crates/holo-docker-core`, `crates/holo-templates`.
- Updated workspace crates: `Cargo.toml`, `holo`, `holo-sys`, `holo-http`, `holo-release`, `holo-config`, `holo-agent`, `holo-cloudflare`, `holo-docker`, `holo-backup`, `holo-update`, `holo-system`, `holo-tui`.
- Docs & repo config: update the workspace layout in `AGENTS.md`, the template path in `README.md`, and the template path rule in `.coderabbit.yaml`.
