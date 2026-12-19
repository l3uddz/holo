# Design

## Context

Built-in templates live in `crates/holo-templates/src/templates/` and are currently rendered with simple `__NAME__` string substitution (`scaffold.rs`), with no questions, no `# holo-answers:` line, and no `holo docker configure` support. Meanwhile, `crates/holo-templates` already owns the `questions/` engine (`schema.rs`, `prompt.rs`), minijinja renderer (`render.rs`), `# holo-answers:` persistence (`managed.rs`), and reconfiguration flow (`community.rs`). See `proposal.md` for why Caddy needs an `http3` option defaulting to `false`.

## Goals / Non-Goals

**Goals:**
- Reuse `holo-templates`'s existing `questions`, `render`, `# holo-answers:`, `--set`, `holo docker configure`, and `holo docker templates --json` machinery for built-in templates that declare questions, starting with `caddy`.
- Keep `dockflare` and `autoheal` completely unchanged (no questions, no `# holo-answers:` line, same header and text).
- Make existing unedited Caddy v7 files upgrade cleanly to v8 (`http3 = false`) on `holo update`, while preserving stored answers on all subsequent upgrades.

**Non-Goals:**
- Introducing a new `holo config` preference or CLI flag specific to HTTP/3.
- Changing Caddy's container image (`lucaslorentz/caddy-docker-proxy:2.13.1`), socket-proxy allow-list, or network topology.

## Decisions

### 1. Expose `http3` as a built-in template `yes-no` question (not a `holo config` preference or one-off flag)
- **Choice**: Define `Template::questions(self) -> Result<Questions>` and `Template::default_answers(self, name: &str) -> Result<Answers>` in `crates/holo-templates/src/scaffold.rs` (returning `Result` with zero `unwrap`/`expect` in production code; empty `Questions` for `Dockflare` and `Autoheal`, and one `yes-no` question `http3` with `default = false` for `Caddy`, parsed from a compile-time `const` TOML snippet pinned in unit tests so it reuses the exact same `Metadata`/`Questions` validation and serialization as community templates).
- **Why not a `holo config` preference (`HOLO_CADDY_HTTP3`)**: Docker Compose has no conditional port syntax, so an environment variable cannot omit `443/udp` from `ports:` in `caddy/compose.yml`.
- **Why not a `--http3` CLI flag on `holo docker new`**: `holo docker new --set`, `holo docker configure`, and `holo docker templates --json` already exist specifically for per-template options; using them avoids single-template flag sprawl and preserves the user's answer across future `holo update` template upgrades.

### 2. Built-in rendering helper in `crates/holo-templates/src/render.rs`
- **Choice**: Add `pub(crate) fn render_builtin(source: &str, name: &str, answers: &Answers) -> Result<String>` sharing `environment()` and `checked_source()` with `render::render()`, but skipping `check_controller()` (since built-in infra templates legitimately hold `holo.ingress.controller: "direct"`).
- **Template text (`crates/holo-templates/src/templates/caddy.yml`)**: Convert `caddy.yml` from `__NAME__` to `[[ name ]]` and `[% if http3 %]` / `[% else %]` / `[% endif %]`:
  - Line 2 (single line right after `# holo-template: ...`): keep the managed-file notice naming `compose.local.yml` and stating the header decides rendering.
  - Line 3 (inserted by `managed::managed_with_answers`): `# holo-answers: {"http3":false}` (or `true`), matching the exact line index (`nth(2)`) that `Inspected::answers()` already parses for repository templates!
  - Under `services."[[ name ]]".labels`: always `holo.ingress.controller: "direct"`; inside `[% if not http3 %]`, add `holo.caddy.servers.protocols: "h1 h2"`.
  - Under `services."[[ name ]]".ports`: always `80/tcp` and `443/tcp`; inside `[% if http3 %]`, add `443/udp`.
  - Comments at the top of `caddy.yml`: match the active `http3` setting (TCP 80/443 only when `false`; TCP 80/443 + UDP 443 + `net.core.rmem_max`/`net.core.wmem_max` tuning note when `true`).
- **Version and hash pin (`crates/holo-templates/src/scaffold.rs`)**: Raise `Template::Caddy` version from `7` to `8`, update the hash pinned in `template_versions_match_their_text`, and include the Caddy questions TOML in the pinned hash input so any edit to either the template text or its question schema forces a version bump.
- **Keep `caddy-docker-proxy` compatibility verified**: `lucaslorentz/caddy-docker-proxy:2.13.1` maps prefixed labels on a container with no site address (`holo.caddy.servers.protocols: "h1 h2"`) to Caddyfile global options (`servers { protocols h1 h2 }`), requires no new Docker API calls from the socket proxy, and keeps `CADDY_ADMIN: "off"` unchanged.

### 3. Managed file format, `new`, `configure`, `templates --json`, and `update`
- **`crates/holo-templates/src/scaffold.rs` and `crates/holo-templates/src/managed.rs`**:
  - Add `Template::render_with_answers(self, name: &str, answers: &Answers) -> Result<String>` (substituting `__NAME__` for `Dockflare`/`Autoheal`, and calling `render::render_builtin` for `Caddy`).
  - Update `Template::render(self, name: &str) -> Result<String>` to delegate to `self.render_with_answers(name, &self.default_answers(name)?)`, so every default render of `Template::Caddy` produces valid rendered YAML (`http3 = false`) rather than raw `[[ name ]]` text.
  - Add `managed::managed_with_answers(template, name, answers) -> Result<String>` and a version-parameterized helper `managed::managed_with_version(template, version, name, answers) -> Result<String>` (used by upgrade unit tests):
    - When `template.first_answers_version().is_none()` (`Dockflare`, `Autoheal`): unchanged 4-field header + `template.render_with_answers(name, answers)?` (no `# holo-answers:` line).
    - When `template.first_answers_version().is_some()` (`Caddy`): writes `# holo-template: template=<t> version=<n> service=<name> sha256=<hex>` on line 1, the single-line managed notice on line 2 (stating that holo manages the file, its header decides how holo renders it, and changes belong in `compose.local.yml`), `# holo-answers: <json>` on line 3, and the rendered template body from line 4 onward, hashing every byte after line 1's LF.
  - Update `managed::managed(template, name) -> Result<String>` to delegate to `managed_with_answers(template, name, &template.default_answers(name)?)`. Update all callers (`scaffold.rs`, `upgrade.rs`, `crates/holo-docker/src/overview.rs:484` test) in commit 1.1 so every intermediate commit compiles cleanly and never writes raw `[[ name ]]` text.
  - Because `Header::parse` keeps its exact 4-field built-in format and `Inspected::answers()` already reads line 3, existing parsers and tooling stay backward-compatible.
- **`crates/holo-docker/src/lib.rs`**:
  - In `new_from_template` / `new_service`: check address, stack target, `check_new`, and (when the stack already exists) `names.check_service` / `names.check_helper` first; then for built-in templates with questions, collect answers via `Questions::ask` (same interactive/non-interactive + `--set` flow as `community.rs`) **before** calling `infra::ensure(config)`, so an invalid `--set` (such as `--set http3=maybe`) or an aborted prompt fails without creating the `infra` stack or writing any file.
  - Render with `managed::managed_with_answers`, write `compose.yml`, and pass the resolved `http3` flag into `caddy_next_steps(name, stack, http3)` so step 1 omits UDP 443 when `false` and includes UDP 443 + `net.core.rmem_max`/`net.core.wmem_max` tuning when `true`.
  - For built-in templates without questions (`dockflare`, `autoheal`): continue refusing `--set` with the existing error.
- **`crates/holo-templates/src/community.rs` (`configure`)**:
  - Branch cleanly on `file.header.origin`:
    - `Origin::BuiltIn(installed)` -> look up `Template::from_name`, require `!template.questions()?.is_empty()` (otherwise bail with the existing `has no questions; change it with holo docker override` error), require `template.version() >= installed` (refusing files from a newer holo), check `force || !file.edited`, read stored answers (using defaults without warning when `installed < first_answers_version`, or warning and starting from defaults when `--force` encounters damaged line 3), prompt/apply `--set`, skip rewrite only when `!file.edited && installed == template.version() && file.has_body_of(&contents)`, and replace via `managed::replace`. Runs zero network requests and zero `docker` commands.
    - `Origin::Repository { .. }` -> unchanged existing path.
- **`crates/holo-templates/src/repos.rs` (`list`)**:
  - Populate `Row.questions` from `template.questions()?` for built-in templates instead of `Questions::default()`.
- **`crates/holo-templates/src/upgrade.rs`**:
  - Add `Template::first_answers_version(self) -> Option<u32>` (`Some(8)` for `Caddy`, `None` for others).
  - Factor the built-in rewrite logic behind a unit-testable seam `render_builtin_upgrade(id: &str, file: &Inspected, template: Template, target_version: u32, first_answers_version: Option<u32>) -> Result<Option<String>>` (taking installed version from `file.header.origin`, `first_answers_version`, and `target_version` explicitly):
    - If `first_answers_version` is `None`: render with `managed_with_version(template, target_version, service, &Answers::default())`.
    - If `installed < first_answers_version` (e.g. Caddy `version <= 7` upgrading to `8`): use `questions.update(service, &BTreeMap::new())` (yields `http3 = false`) and render with `# holo-answers: {"http3":false}`.
    - If `installed >= first_answers_version` (e.g. future Caddy `v8 -> v9`): read `file.answers()`; if missing/corrupted, log an error pointing to `holo docker configure --force <id>` and return `Ok(None)` so the caller marks `TemplateStatus::Failed` (matching `upgrade_repo.rs::damaged`); otherwise resolve with `questions.update(service, &stored)` to preserve `http3` across future versions.
    - Because `Template::Caddy.version()` and `first_answers_version` are both `8` today, end-to-end tests in `update.rs` cover `v7 -> v8` migration while unit tests against `render_builtin_upgrade` cover `v8 -> v9` answer preservation (`http3 = true`) and `v8 -> v9` damaged-answers failure.
    - `holo update --check` continues showing `-> 8` for unedited v7 Caddy files and `edited` for hand-edited ones, with no network or Docker calls.

### 4. Secrets, error handling, and complexity
- `http3` is a non-secret boolean (`yes-no`); no secret is accepted, stored, or logged. `crates/holo/src/main.rs` already redacts `--set` parse errors.
- Keep `configure_builtin`, `resolve_builtin_answers`, and `render_builtin_managed` as small focused helpers so every production function stays under cognitive complexity 10 and returns `anyhow::Result` without panicking.

## Risks / Trade-offs

- [Existing hosts upgrading from Caddy v7 to v8 drop UDP 443 and HTTP/3 after `holo update` + `holo docker up infra`] → Intentional per user decision; documented in `docs/upgrade-notes.md` with the one-line opt-in command (`holo docker configure infra/caddy --set http3=true` + `holo docker up infra`). Existing `compose.local.yml` overrides setting `holo.caddy.servers.protocols: "h1 h2"` stay valid and harmless.
- [Hand-edited Caddy v7 files] → Protected by checksum verification (`holo update` refuses to overwrite without `--force`, matching existing behavior).
- [Tests in `crates/holo/tests/cli.rs` and `templates.rs` that run `holo docker new caddy --template caddy` or `holo docker configure infra/caddy`] → Non-interactive test runs automatically take `default = false` for `http3`; update assertions that expect `443/udp` by default or expect `configure infra/caddy` to fail (switching the built-in refusal test to `infra/dockflare`).
