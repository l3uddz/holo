# Proposal

## Why

Tunnel routes (#4) need Dockflare and cloudflared, but holo gives no help in setting them up. Today a user builds several containers, a network layout and a socket proxy by hand, and nothing tells them when no tunnel is running. This change delivers issue #5. It builds on #10, which added `holo env` for the tunnel token.

## What Changes

- `holo docker new` gains `--template <template>`. The only template is `dockflare`. `holo docker new core dockflare --template dockflare` creates `core/dockflare/compose.yml` with four containers:
  - Dockflare, with its web UI published on `127.0.0.1:5000` only, reached through an SSH tunnel for the setup wizard, and on its own networks rather than the stack's;
  - Redis, as Dockflare's cache, with no internet access;
  - a Docker socket proxy with a default-deny allow-list of the read-only calls Dockflare needs (`wollomatic/socket-proxy`);
  - cloudflared in external mode.
- `--image` is now required only without `--template`. `--template` cannot be used with `--image`, `--public`, `--private` or `--port`.
- The template reads the tunnel token and tunnel ID from the variables `TUNNEL_TOKEN` and `TUNNEL_ID`, which the user stores with `holo env set`. Compose stops with a hint that names the command until both are stored. holo never sees the Cloudflare API token, because the user enters it in Dockflare's setup wizard.
- All state lives in a bind mount under `${HOLO_DATA_DIR}/<name>`. There are no named volumes, so a future `holo backup` picks it up.
- New label `holo.ingress.controller: tunnel`. The template puts it on the cloudflared container. holo attaches a container that has it to `tunnel_network`, as it does for routed services. So cloudflared reaches every routed service, and `up` creates the tunnel network even in a stack without routes.
- New check after `holo docker up`: when holo wired at least one tunnel route and no running container has the controller label, it warns that the routes are not served. The warning never fails the command.
- `holo docker new --template dockflare` logs the next steps: store the two variables, set `public_domain`, run `holo docker up`, and open the wizard.
- README: a setup guide for Dockflare, the controller label, and how to label a cloudflared container the user set up by hand. The roadmap entry for the template is removed.

No `holo config` preference or `HOLO_*` variable is added or changed. The one new generated content is the controller's network entry in `compose.auto.ingress.yml`, which follows the existing format.

## Non-goals

- Community or user-provided templates, and templates other than `dockflare`. The roadmap keeps community templates.
- Dockflare's managed mode, where Dockflare starts cloudflared itself. Its socket proxy would need to create containers, which is close to root on the host.
- Creating the Cloudflare tunnel, DNS records or Access groups. The user creates the tunnel in the Cloudflare dashboard. holo creates nothing in Cloudflare.
- Dockflare's email add-on and its `INTERNAL_BOOTSTRAP_SECRET`.
- `direct` routes through Caddy.
- Checking the extra container names of the template (`<name>-redis`, `<name>-socket-proxy`, `<name>-cloudflared`) against other registered stacks. The design records this limit.

## Open decision

The tunnel token and tunnel ID are `holo env` variables in this plan, as the #5 comment records. Values that holo itself reads belong in `holo config`; values that only a container reads, especially secrets, belong in `holo env`. Moving them to `holo config` would cost more than renaming. `holo config` prints values in full, `config.toml` does not get mode 0600, and trace logs show `HOLO_*` values unmasked. The token would need the masking and file protection that `holo env` already has. The tunnel ID is not secret, so it could be a preference, but holo does not read it.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: `holo docker new` accepts `--template dockflare` as an alternative to `--image`. New requirements cover the Dockflare template's content, its required variables and its next-steps log.
- `service-ingress`: a container with `holo.ingress.controller: tunnel` joins the tunnel network. The order of the route checks gains the controller check. `up` warns when routes exist but no controller runs.

## Compatibility

Existing stacks deploy the same way. A stack without the controller label gets the same ingress file and the same `docker` commands as before. The one exception: after a routed `holo docker up`, holo also runs `docker ps` to look for a controller. A host whose cloudflared was set up by hand, without the label, gets a warning on each routed `up` until the user adds the label. The README explains how. Adding the label changes only that container's networks: holo then attaches it to `tunnel_network`. The README describes the migration as a note, not a breaking change, because there are no users yet.

## Impact

- Issue #5 stays open after the merge until the live acceptance passes, so the PR references it without a closing keyword.
- `crates/holo-docker`: `lib.rs` (the `--template` option), `scaffold.rs` (template choice and the Dockflare template), `ingress.rs` (the controller label), `deploy.rs` (the controller check after `up`).
- `crates/holo/tests/cli.rs`: the fake `docker` answers `ps`; command-sequence assertions for routed `up` gain the `ps` call.
- `README.md`, `AGENTS.md`, and the `service-management` and `service-ingress` specs.
- New images in the template: `alplat/dockflare`, `redis`, `wollomatic/socket-proxy` and `cloudflare/cloudflared`, each pinned to a tag. No new Rust dependencies.
