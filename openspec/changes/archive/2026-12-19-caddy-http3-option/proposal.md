# Proposal

## Why

holo's built-in Caddy template (`version=7`) always publishes `443/udp` and leaves Caddy's default `h1 h2 h3` protocols enabled. Caddy then sends `Alt-Svc: h3=":443"; ma=2592000`, so Chromium browsers and Apple `CFNetwork` clients automatically upgrade `holo.ingress: direct` streams to HTTP/3 over Caddy's userspace `quic-go` (loss-based congestion control, no BBR). On WAN links, high-bitrate direct media streams can drop to a fraction of kernel TCP BBR throughput while clients stay pinned to HTTP/3.

## What Changes

- **Built-in template questions and answers support**: Allow built-in templates that declare questions (starting with `caddy`) to use holo's existing question engine: interactive prompts and `--set <question>=<answer>` in `holo docker new`, stored answers in `# holo-answers:` on line 3, reconfiguration via `holo docker configure`, and question metadata in `holo docker templates --json`. Built-in templates without questions (`dockflare`, `autoheal`) stay unchanged.
- **New `http3` option on the built-in `caddy` template (version 7 -> 8)**:
  - `http3` (`yes-no`, default `false`): prompted during interactive `holo docker new caddy --template caddy` and `holo docker configure caddy`, or set with `--set http3=true|false`.
  - When `http3 = false` (default): omits `443/udp` from `ports`, sets label `holo.caddy.servers.protocols: "h1 h2"` on the Caddy service so direct routes stay on HTTP/2 over kernel TCP BBR and clients with cached `Alt-Svc` fall back immediately to TCP, and omits UDP 443 from the post-create next steps.
  - When `http3 = true`: publishes `443/udp`, omits `holo.caddy.servers.protocols` (leaving Caddy's default `h1 h2 h3` enabled), includes UDP 443 in next steps, and documents host UDP buffer tuning (`net.core.rmem_max` / `net.core.wmem_max`) in the template comments and Caddy docs.
- **Automatic migration on `holo update`**: Existing unedited Caddy files at version 7 or earlier (which have no `# holo-answers:` line) upgrade to version 8 with `http3 = false` and gain `# holo-answers: {"http3":false}`. Future Caddy template updates (`v8+`) preserve the stored `http3` answer.
- **Documentation and agent topics**: Update `docs/caddy.md`, `docs/routes.md`, `docs/host-setup.md`, `docs/services.md`, `docs/templates.md`, `docs/upgrade-notes.md`, `crates/holo-agent/topics/{services,routes,update}.md`, and `AGENTS.md` to explain why HTTP/2 + TCP BBR is preferable for WAN media streaming behind Caddy, how to toggle `http3` with `holo docker configure`, and how to tune host UDP buffers when HTTP/3 is enabled.

### Scope and non-goals

- **GitHub issue**: None (no issue exists for this change).
- **Non-goals**:
  - Adding questions to `dockflare` or `autoheal`.
  - Adding a new `holo config` host preference or `HOLO_*` environment variable (Docker Compose cannot conditionally omit a `ports:` entry via environment variables).
  - Changing Caddy's image version (`lucaslorentz/caddy-docker-proxy:2.13.1`), socket-proxy allow-list, network layout, or data directory layout.
- **Commands, options, preferences, and generated files**:
  - Commands/options changed: `holo docker new --template caddy` now accepts `--set http3=true|false` (and prompts on a terminal); `holo docker configure` now accepts a Caddy service; `holo docker templates --json` now populates `questions` for `caddy`.
  - Preferences (`holo config` / `HOLO_*`): none added, changed, or removed.
  - Generated files: none changed. Managed `<name>/compose.yml` for `caddy` rises to version 8 and stores `# holo-answers: {"http3":<bool>}` on line 3.
- **Compatibility and migration**:
  - Existing stacks keep the same layout, data directory, network names, and `compose.local.yml` overrides.
  - **Behavior change on `holo update` + `holo docker up infra`**: existing unedited Caddy v7 services switch to `http3 = false` (dropping `443/udp` and setting `holo.caddy.servers.protocols: "h1 h2"`). A migration note in `docs/upgrade-notes.md` explains the change, notes that existing `holo.caddy.servers.protocols: "h1 h2"` overrides in `compose.local.yml` remain compatible (and can now be removed), and shows `holo docker configure caddy --set http3=true` followed by `holo docker up infra` for hosts that want HTTP/3 enabled.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: Update Caddy template service ports/labels, managed file `# holo-answers:` line for built-in templates with questions, `--set` acceptance on `holo docker new --template caddy`, and Caddy post-create next steps.
- `community-templates`: Allow `holo docker configure` on built-in templates that define questions (keeping refusal for built-in templates without questions such as `dockflare` and `autoheal`), and expose built-in template questions in `holo docker templates --json`.
- `updates`: Update built-in template upgrade rules so `holo update` preserves `# holo-answers:` on built-in templates with questions and migrates pre-question Caddy files (version `< 8`) using the `http3 = false` default.

## Impact

- `crates/holo-templates`: `templates/caddy.yml`, `scaffold.rs`, `managed.rs`, `render.rs`, `community.rs`, `repos.rs`, `upgrade.rs`.
- `crates/holo-docker`: `lib.rs` (`new_from_template`, `new_service`, `caddy_next_steps`), `overview.rs` (updated `managed::managed` call).
- `crates/holo-agent`: `topics/services.md`, `topics/routes.md`, `topics/update.md`.
- `crates/holo/tests/`: `cli.rs`, `templates.rs`, `update.rs`.
- `docs/`: `caddy.md`, `routes.md`, `host-setup.md`, `services.md`, `templates.md`, `upgrade-notes.md`, and `AGENTS.md`.
