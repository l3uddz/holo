## Context

`holo docker access` lives in `access.rs`, `access_plan.rs` and `dockflare_state.rs` of `holo-docker`, and uses `access.rs` and `probe.rs` of `holo-cloudflare`. It also used helpers in other modules: label writes and undo in `overrides.rs`, the resolved configuration and a service stop in `deploy.rs`, and recovery after a signal in `interrupt.rs`.

## Decisions

- Delete the command's modules, its end-to-end tests in `crates/holo/tests/access.rs`, and the helpers that only it used. `local_yaml.rs` keeps its reader of map entries as a test helper.
- `interrupt.rs` drops the recovery state and the report that only the access command set. The first signal stops the child group as before.
- `holo-cloudflare` keeps the client, token, zones and DNS records that direct routes use. `PERMISSIONS` lists only the two zone permissions.
- The Dockflare template's comment changes, so its version rises to 8 with a new pinned hash.

## Risks

- A user who relied on `holo docker access` loses the command. Labels it wrote stay in `compose.local.yml` and keep working. `docs/upgrade-notes.md` says so.
