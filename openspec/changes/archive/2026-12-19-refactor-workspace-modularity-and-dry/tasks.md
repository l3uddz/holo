# Tasks

## 1. Consolidate shared OS and HTTP primitives

- [x] 1.1 `refactor(sys): unify FileLock, temp naming, XDG, and exit_code` — Add `FileLock` (with `Drop::unlock()` and `try_shared`), shared bounded temp-file creation, `xdg.rs`, and `process::exit_code` in `crates/holo-sys`; switch `holo-config`, `holo-agent`, `holo-docker`, `holo-backup`, `holo-update`, and `holo` callers over; drop legacy `holo_config::{parent_dir, sync_dir}` re-exports. Verify with `cargo test --workspace`.
- [x] 1.2 `refactor(http): share api_origin and verified release downloads` — Add `holo_http::api_origin` (reused by `holo-cloudflare`, `holo-release`, and `holo-backup/src/notify.rs`) and `holo_release::Client::download_verified` (reused by `holo-update` and `holo-docker/src/repos.rs`). Verify with `cargo test --workspace`.

## 2. Extract `holo-docker-core` and `holo-templates` crates

- [x] 2.1 `refactor(docker): extract holo-docker-core crate` — Break the five leaf edges (`compose` file constants, `stack::INFRA_STACK`, `compose::{resolved_for_backup,run_with_profile_fallback}`, `ingress_kind::Kind`, `target::registered_stack`) and create non-CLI `crates/holo-docker-core` (`files`, `interrupt`, `exec` with `exec::Runner`, `lock`, `socket`, `dotenv`, `stack`, `ingress_kind`, `target`, `address`, `registry`, `compose`, `view`); point `holo-backup` at `holo-docker-core` so it drops `holo-docker`/`holo-cloudflare`/template deps. Verify with `cargo test --workspace`.
- [x] 2.2 `refactor(templates): extract holo-templates crate from holo-docker` — Create non-CLI `crates/holo-templates` (built-in `templates/`, `scaffold` with `check_new_name` and without unused `clap::ValueEnum`, `managed`, `infra`, `repos`, `questions`, `render`, `template_check`, `template_folder`, `community`, `upgrade`, `upgrade_repo`); point `holo-docker` and `holo-update` at it so `holo-update` drops `holo-docker`/`holo-cloudflare`. Verify with `cargo test --workspace`.

## 3. Decompose monolithic source files

- [x] 3.1 `refactor(docker): split deploy, local_yaml, and overrides modules` — Split `holo-docker/src/{deploy,local_yaml,overrides}.rs` into focused directory modules. Verify with `cargo test --workspace`.
- [x] 3.2 `refactor(templates): split questions and agent guidance modules` — Split `holo-templates/src/questions.rs` and `holo-agent/src/guidance.rs` into focused directory modules. Verify with `cargo test --workspace`.
- [x] 3.3 `refactor(tui): split state and screen monoliths into submodules` — Split `holo-tui/src/state.rs` (`app`, `input`, `shortcuts`) and `holo-tui/src/screen.rs` (`screen`, `services_view`, `backups_view`). Verify with `cargo test --workspace`.
- [x] 3.4 `refactor(backup): split run monolith into submodules` — Split `holo-backup/src/run.rs` into `run/{mod,archive_run,retention_run}.rs`. Verify with `cargo test --workspace`.

## 4. Workspace manifest, visibility, and idiom polish

- [x] 4.1 `chore(workspace): unify crossterm dep and tighten public exports` — Move `crossterm` (`events`, `use-dev-tty`) into `[workspace.dependencies]`, standardize `crossterm::` imports, drop redundant `rustix` feature override in `crates/holo-tui/Cargo.toml`, gate `holo_sys::fs::next_temp_counter` behind `test-hooks`, restrict `holo_cloudflare::PERMISSIONS` to `pub(crate)`, and fix stale doc comments in `holo-sys/src/fs.rs` and `holo-config/src/cli.rs`.
- [x] 4.2 `refactor(cli): remove complexity workarounds and illegal states` — Eliminate `main.rs::run_with_config`'s dead arm, wrap `DockerCommand::Override(overrides::OverrideArgs)`, return `Result<Lookup>` directly from `address::one`, separate logging from `Disabled::skips`, replace `ingress::Wiring`'s mutually exclusive fields with `WiringLabels`, and remove redundant clones in `managed::has_body_of`. Verify with `cargo test --workspace`.
- [x] 4.3 `docs(repo): update AGENTS.md, README.md, and coderabbit paths` — Update the crate and module layout in `AGENTS.md`, update the template path in `README.md`, and update `.coderabbit.yaml` (`crates/holo-docker/src/templates/**` -> `crates/holo-templates/src/templates/**`).

## 5. Verification

- [x] 5.1 Run `openspec validate --all --strict` and `mise run ci` (verification only, no file edits or commit).
