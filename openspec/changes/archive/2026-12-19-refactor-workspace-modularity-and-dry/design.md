# Design

## Context

This change is a strictly behavior-preserving structural refactor that builds on the three behavioral fix changes. Every observable contract in `openspec/specs/` stays identical; the goal is verified acyclic crate dependency boundaries, faster incremental compilation for `holo-backup` and `holo-update`, cohesive modules, and zero duplicated OS/HTTP primitives.

## Goals / Non-Goals

**Goals:**
- Decouple `holo-backup` from `holo-docker`/`holo-templates`/`holo-cloudflare`/`holo-release`, and decouple `holo-update` from `holo-docker`/`holo-cloudflare`, with zero cyclic imports.
- Break all 700+ production-line monoliths into single-responsibility submodules with cognitive complexity `< 10` without awkward workarounds.
- Centralize pure OS-level primitives in `holo-sys` and HTTP/release boilerplate in `holo-http`/`holo-release`.
- Eliminate workspace dependency, visibility, and Rust idiom nits.

**Non-Goals:**
- Any observable behavioral change (exit codes, messages, file formats, CLI flags).
- Adding any new third-party dependency.
- Removing `holo-docker` or `holo-update` from `holo-tui` (`holo-tui/src/palette.rs:103` uses `holo_update::is_plugin_name`, and `holo-tui` displays `holo_docker::overview`).
- Moving `write_stacks`, `write_stacks_json`, or `is_stack_enabled` out of `holo-config` (both `holo-agent/src/lib.rs:129` and `holo-system` use them without depending on Docker crates).

## Decisions

### 1. Verified acyclic 3-tier crate extraction (`holo-docker-core` and `holo-templates`)

Before assigning modules, every production and `#[cfg(test)]` `crate::` import across all 43 files of `crates/holo-docker/src/` was mapped. Five specific leaf edges are broken cleanly during extraction so the 3-tier DAG has zero cycles:

1. `compose.rs` currently imports only `FILE` string constants from `labels.rs`, `networks.rs`, and `ingress.rs` -> move `LABELS_FILE`, `NETWORKS_FILE`, and `INGRESS_FILE` into `holo_docker_core::compose` and re-export them as `labels::FILE`, `networks::FILE`, and `ingress::FILE` in `holo-docker`.
2. `target.rs` and `stacks.rs` currently import only `infra::NAME` (`"infra"`) -> define `pub const INFRA_STACK: &str = "infra";` in `holo_docker_core::stack` and re-export `pub const NAME: &str = INFRA_STACK;` in `holo_templates::infra`.
3. `view.rs` currently calls `Deployment::new(..).resolved_for_backup()`, which only uses `stack_default(config, name)`, `compose::stage_as`, `compose::command_for_view`, `resolve_exports` (`config.exports()` + `socket::docker_gid`), `run_with_profile_fallback` (`deploy.rs:1148`), and `compose::parse_config` -> move `stack_default`, `resolve_exports`, `run_with_profile_fallback`, and `resolved_for_backup` into `holo_docker_core::compose` so `view.rs` has zero dependency on `deploy::Deployment` (and `deploy.rs` calls the same `resolve_exports` and `run_with_profile_fallback` helpers).
4. `scaffold.rs` currently imports only `ingress::Kind` (3-variant enum + `as_str()`) and derives an unused `clap::ValueEnum` on `Template` -> move `Kind` into `holo_docker_core::ingress_kind` (re-exported by `holo_docker::ingress`), and drop the unused `clap::ValueEnum` derive so neither `holo-docker-core` nor `holo-templates` depends on `clap`.
5. `community.rs` currently imports `registered_stack` and `check_new_name` from `holo-docker/src/lib.rs` -> move `registered_stack` (and `only_stack`) into `holo_docker_core::target` (it only calls `target::unknown`, `target::ensure_registered`, and `INFRA_STACK`) and move `check_new_name` into `holo_templates::scaffold` (it only calls `scaffold::check_name` and `holo_docker_core::registry::services_elsewhere`).

#### Complete module & internal-import map

- **`crates/holo-docker-core`** (workspace deps: `holo-config`, `holo-log`, `holo-sys`; external deps: `anyhow`, `dotenvy`, `rustix`, `serde`, `serde_json`, `signal-hook`, `tracing` — no `clap`, `reqwest`, `minijinja`, `flate2`, `tar`, `toml`, `sha2`):
  - `files.rs` -> *(none)*
  - `interrupt.rs` -> *(none)*
  - `exec.rs` (+ `exec::Runner<'a>`) -> `interrupt`
  - `lock.rs` -> *(none)*
  - `socket.rs` -> `exec`, `interrupt`
  - `dotenv.rs` -> *(none)*
  - `stack.rs` (+ `INFRA_STACK`) -> *(none; `#[cfg(test)]` uses `target`)*
  - `ingress_kind.rs` (`Kind`) -> *(none)*
  - `target.rs` (+ `registered_stack`) -> `stack`
  - `address.rs` -> `stack`, `target`
  - `registry.rs` (non-CLI functions extracted from `stacks.rs`: `create`, `StackNesting`, `stack_nesting`, `services_elsewhere`, `Registry`, `registry`, `unfinished_services`) -> `stack`, `target`
  - `compose.rs` (+ `LABELS_FILE`, `NETWORKS_FILE`, `INGRESS_FILE`, `stack_default`, `resolve_exports`, `run_with_profile_fallback`, `resolved_for_backup`) -> `exec`, `files`, `interrupt`, `socket`, `stack`
  - `view.rs` -> `compose`, `registry`, `stack`

- **`crates/holo-templates`** (workspace deps: `holo-config`, `holo-docker-core`, `holo-log`, `holo-release`, `holo-sys` — no `clap`, `holo-docker`, `holo-cloudflare`):
  - `questions/` -> *(none)*
  - `render.rs` -> `questions`, `repos`
  - `repos.rs` -> `managed`, `questions`, `render`, `scaffold`
  - `managed.rs` -> `holo_docker_core::{files, stack}`, `questions`, `render`, `repos`, `scaffold`
  - `scaffold.rs` (+ `templates/`, `check_new_name`) -> `holo_docker_core::{compose::yaml_string, files, ingress_kind::Kind, registry::services_elsewhere, stack}`, `managed`
  - `template_check.rs` -> `holo_docker_core::{compose, exec, stack}`, `scaffold`
  - `template_folder.rs` -> `holo_docker_core::files`, `managed`, `questions`, `render`, `repos`, `scaffold`, `template_check`
  - `infra.rs` -> `holo_docker_core::{address, registry, stack}`, `managed`, `scaffold`, `template_check`
  - `community.rs` -> `holo_docker_core::{address, dotenv, stack, target}`, `infra`, `managed`, `questions`, `repos`, `scaffold`, `template_check`
  - `upgrade.rs` -> `holo_docker_core::stack`, `managed`, `scaffold`, `upgrade_repo`
  - `upgrade_repo.rs` -> `holo_docker_core::dotenv`, `community`, `managed`, `questions`, `repos`, `upgrade`

- **`crates/holo-docker`** (workspace deps: `holo-agent`, `holo-cloudflare`, `holo-config`, `holo-docker-core`, `holo-log`, `holo-sys`, `holo-templates`):
  - Retains `labels.rs`, `networks.rs` (calls `holo_templates::managed` & `scaffold::Template`), `ingress.rs` (re-exports `holo_docker_core::ingress_kind::Kind`), `overview.rs` (calls `holo_templates::managed`), `deploy/`, `controllers.rs`, `cleanup.rs`, `conventions.rs`, `dns.rs`, `dns_plan.rs`, `ghcr.rs`, `git.rs`, `checkout.rs`, `images.rs`, `local_yaml/`, `mounts.rs`, `ops.rs`, `overrides/`, `project.rs`, `stacks.rs` (thin clap CLI calling `holo_docker_core::registry`), and `lib.rs` (CLI wiring).

- **Workspace crate DAG (strictly acyclic)**:
  - `holo-sys` -> *(no workspace deps)*
  - `holo-http` -> *(no workspace deps)*
  - `holo-log` -> *(no workspace deps)*
  - `holo-config` -> `holo-sys`, `holo-log` *(keeps `write_stacks`, `write_stacks_json`, `is_stack_enabled`, `STACK_DISABLED_MARKER`)*
  - `holo-agent` -> `holo-config`, `holo-log`, `holo-sys` *(unchanged; keeps calling `holo_config::write_stacks`)*
  - `holo-system` -> `holo-config`, `holo-log` *(unchanged; keeps calling `holo_config::is_stack_enabled`)*
  - `holo-release` -> `holo-config`, `holo-http`
  - `holo-cloudflare` -> `holo-config`, `holo-http`
  - `holo-docker-core` -> `holo-config`, `holo-log`, `holo-sys`
  - `holo-templates` -> `holo-config`, `holo-docker-core`, `holo-log`, `holo-release`, `holo-sys`
  - `holo-docker` -> `holo-agent`, `holo-cloudflare`, `holo-config`, `holo-docker-core`, `holo-log`, `holo-sys`, `holo-templates`
  - `holo-backup` -> `holo-config`, `holo-docker-core`, `holo-http`, `holo-log`, `holo-sys`, `holo-system` *(drops `holo-docker`, `holo-templates`, `holo-cloudflare`, `holo-release`, `holo-agent`)*
  - `holo-update` -> `holo-agent`, `holo-config`, `holo-log`, `holo-release`, `holo-sys`, `holo-templates` *(drops `holo-docker`, `holo-cloudflare`)*
  - `holo-tui` -> `holo-backup`, `holo-config`, `holo-docker`, `holo-log`, `holo-sys`, `holo-update` *(unchanged; needs `holo_docker::overview` and `holo_update::is_plugin_name`)*
  - `holo` -> binary wiring all command crates.

### 2. Monolith decomposition into directory modules
- `holo-docker/src/deploy/` -> `mod.rs` (lifecycle orchestration), `stage.rs` (staging/snapshots/generation), `prepare.rs` (host prep, networks, GHCR, DNS, wiring), `checks.rs` (conventions, outdated Caddy, unfinished services).
- `holo-docker/src/local_yaml/` -> `mod.rs`, `scan.rs` (line/block/flow scanner), `scalar.rs` (quoting/escapes), `edit.rs` (line mutations).
- `holo-docker/src/overrides/` -> `mod.rs` (flag edits & validation rollback), `editor.rs` (shell editor & `EditorSignals`).
- `holo-templates/src/questions/` -> `mod.rs`, `schema.rs` (parsing & validation), `prompt.rs` (interactive TTY prompts).
- `holo-agent/src/guidance/` -> `mod.rs`, `block.rs` (marker parser & renderer), `record.rs` (offered-folders record).
- `holo-backup/src/run/` -> `mod.rs` (entry & planning), `archive_run.rs` (parallel workers & manifest), `retention_run.rs` (local deletion & remote handoff).
- `holo-tui/src/` -> split `state.rs` into `app.rs` (data model, refresh, filter/selection), `input.rs` (key/mouse routing & overlays), and `shortcuts.rs`; split `screen.rs` into `screen.rs` (shell/header/footer/output), `services_view.rs` (stacks/services table + `Columns` solver), and `backups_view.rs`.

### 3. Shared OS and HTTP primitives (`holo-sys`, `holo-http`, `holo-release`)
- **`holo-sys/src/lock.rs`**: Provide `pub struct FileLock { file: File }` whose `Drop` calls `let _ = self.file.unlock();`, with `FileLock::try_exclusive`, `FileLock::lock_waiting`, and `FileLock::try_shared`. Reuse it for `holo-config`'s `BackupLock` and config `Lock`, and `holo-docker-core`'s `StackLock` and `NetworksLock`. Share one bounded temp-file helper between `fs.rs` and `lock.rs`.
- **`holo-sys/src/xdg.rs`**: Provide `config_home`, `data_home`, and `state_home` (each accepting an env closure for deterministic tests and enforcing `is_absolute()` per the XDG spec), replacing duplicated logic in `holo-config`, `holo-update`, `holo-agent`, and `holo-backup`.
- **`holo-sys/src/process.rs`**: Add `pub fn exit_code(status: ExitStatus) -> ExitCode` (shared by `holo/src/plugin.rs` and `holo-docker/src/ops.rs`). Keep `holo-sys` strictly to OS-level primitives: leave `git`/`ask` helpers in their domain crates (`holo-docker`, `holo-agent`).
- **`holo-http/src/lib.rs`**: Add `pub fn api_origin(default: &str, test_var: &str, env: impl Fn(&str) -> Option<String>) -> Result<(String, bool)>` (returning `(origin, is_test_origin)` with `cfg(debug_assertions)` centralized in one place), reused by `holo-cloudflare`, `holo-release`, and `holo-backup/src/notify.rs`.
- **`holo-release/src/github.rs`**: Add `Client::download_verified(repo, release, asset_name, archive_limit)` (downloading `SHA256SUMS` first, then the archive, then verifying SHA-256) shared by `holo-update` and `holo-templates/src/repos.rs`.

### 4. Workspace manifest, visibility, and Rust idiom cleanup
- Move `crossterm = { version = "0.29.0", default-features = false, features = ["events", "use-dev-tty"] }` into root `[workspace.dependencies]`, import `crossterm::` uniformly across `holo-tui`, and drop the partial `features = ["event"]` override on `rustix` in `crates/holo-tui/Cargo.toml`.
- Gate `holo_sys::fs::next_temp_counter` behind `#[cfg(any(test, feature = "test-hooks"))]` (enabling `holo-sys = { workspace = true, features = ["test-hooks"] }` in `holo-config`'s `[dev-dependencies]`, matching `holo-docker`).
- Restrict `holo_cloudflare::PERMISSIONS` to `pub(crate)`.
- Fix `holo/src/main.rs`: parse `Command` cleanly without a dead `Helper | Completions` arm.
- Fix `holo-docker/src/lib.rs`: replace `DockerCommand::Override { .. }` + `override_request()` with `DockerCommand::Override(overrides::OverrideArgs)`, and split `Disabled::skips` logging from its predicate.
- Fix `holo-docker-core/src/address.rs`: return `Result<Lookup>` directly from `one()` and remove `struct NotFound`.
- Fix `holo-docker/src/ingress.rs`: replace `Wiring`'s mutually exclusive `extra_labels`/`route` with `enum WiringLabels { None, Extra(..), Route(..) }`.
- Remove legacy `holo_config::{parent_dir, sync_dir}` re-exports and update `holo-backup` and `holo-update` to call `holo_sys::fs::{parent_dir, sync_dir}` directly; fix stale doc comments in `holo-sys/src/fs.rs:281` and `holo-config/src/cli.rs:101-105`; avoid extra `String` clones in `managed::has_body_of`.
- Update `.coderabbit.yaml` (`crates/holo-docker/src/templates/**` -> `crates/holo-templates/src/templates/**`), `README.md` (`crates/holo-docker/src/templates/` -> `crates/holo-templates/src/templates/`), and `AGENTS.md`.

## Risks / Trade-offs

- [Splitting `holo-docker` touches many internal imports, `AGENTS.md`, and `.coderabbit.yaml`] → Order commits cleanly (shared `holo-sys`/`holo-http` helpers first, then `holo-docker-core`, then `holo-templates`, then monolith splits, then idiom polish and doc/config updates) and run `cargo test --workspace` after every commit.
- [Keeping `overview.rs` and `networks.rs` in `holo-docker` leaves `holo-tui` depending on `holo-docker`] → Deliberate KISS trade-off: `holo-tui` already depends transitively on `holo-templates` via `holo-update`, and keeping `overview.rs`/`networks.rs` in `holo-docker` avoids splitting `managed` across crates while still letting `holo-backup` and `holo-update` shed heavy unrelated dependencies.
