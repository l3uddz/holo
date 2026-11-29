# Proposal

## Why

Dockflare's web UI listens only on `127.0.0.1:5000`, so the user needs an SSH forward to reach it from another machine. The template and the README tell the user to route it with `holo.ingress: private` and `holo.port: "5000"`. That advice is unsafe in two ways:

- It puts Dockflare on the shared tunnel network, where every routed service can reach the UI.
- It uses `dockflare_private_group`. When Dockflare cannot find that Access policy, it publishes the route without Access.

Issue #29 asks for a safer opt-in route. Now that `holo docker override` (#28) exists, the route can ship turned off, and one command turns it on.

## What Changes

- **Template version 3.** Raise the `dockflare` template from version 2 to 3. `holo update` rewrites unedited v2 files on every host.
- **Route labels.** The `<name>` service gets Dockflare's own route labels, with the route off:
  - `dockflare.enable: "false"`;
  - `dockflare.hostname: "<name>.${HOLO_PUBLIC_DOMAIN:-public-domain-unset.invalid}"`. The fallback keeps `holo docker up`, `config` and `down` working without `public_domain`;
  - `dockflare.service: "http://<name>:5000"`;
  - `dockflare.access.groups: "authenticated-default"`, pinned to Dockflare's built-in policy. It does not follow `dockflare_private_group`.

  The template still sets no `holo.ingress` label, so holo plans no route for the UI and never puts Dockflare on the tunnel network.
- **cloudflared networks.** `<name>-cloudflared` joins `default` and `<name>_egress` explicitly. It can then reach `<name>:5000`. Services on the stack network and the tunnel network still share no network with Dockflare. holo still adds the tunnel network to cloudflared as before.
- **Turning the route on.** The template comments, the README and the next-step log lines after `holo docker new --template dockflare` name the opt-in:
  ```sh
  holo docker override dockflare --label dockflare.enable=true
  holo docker up
  ```
- **The usual way to reach the UI.** Most hosts are headless, so the README presents this route as the way to reach the UI after the setup wizard. For an SSO login, the user points `dockflare.access.groups` at a Dockflare group that uses their identity provider, with `holo docker override`.
- **Remove the wrong advice.** Remove the `holo.ingress: private` advice from the template's `ports` comment and from step 5 of the README's Dockflare setup.
- **Correct the README.** Two claims are wrong:
  - "The built-in groups always exist": in fact, Dockflare finds a policy by name. A missing policy, or a failed Access API call, leaves a route open.
  - "only the host itself can reach its web UI": this stops being true once the route is on.
- **Security notes in the README:**
  - the Cloudflare API token's permissions;
  - never turn off Dockflare's own password login;
  - a check that an unauthenticated visit lands on the Cloudflare Access login;
  - a Zone Default Policy as a backstop;
  - the caveats: a reused hostname, and the grace period before a route that was turned off disappears.
- **Migration check.** The README lists the v2 overrides and tunnel rules to check before the first v3 `up`, with the fix for each.
- **Access as a precondition.** Before the opt-in, the README has the user check the Access group in Dockflare's UI. After it, they make a private-window check, and if it fails, delete the route at once.

Commands, options and preferences: none added, changed or removed. `dockflare_private_group` (`HOLO_DOCKFLARE_PRIVATE_GROUP`) keeps its meaning for other services. The template's UI route ignores it.

Generated files: no new file. `compose.yml` of a Dockflare service changes through the template rewrite. `compose.auto.ingress.yml` stays the same for a stack whose Dockflare override has no `holo.ingress`.

## Non-goals

- holo does not check that the Access policy exists or that Access protects the route. That needs Dockflare's login or an HTTP probe, which holo does not have.
- No route log line and no `holo.ingress.hostname` label for this route. holo does not plan it; Dockflare reads the labels itself.
- No new preference for the UI hostname or its Access group. A user who wants another one sets `dockflare.hostname` or `dockflare.access.groups` with `holo docker override`.
- The route is not turned on by default.
- No change to how holo plans routes for other services.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: the Dockflare requirements change:
  - "Dockflare web UI": it gains the route labels, turned off;
  - "Dockflare template networks": cloudflared also joins `<name>_egress`;
  - "Next steps after a Dockflare template": it gains the opt-in step.

## Impact

- `crates/holo-docker/src/templates/dockflare.yml`: the labels, cloudflared's networks and the comments.
- `crates/holo-docker/src/scaffold.rs`: `Template::version` goes to 3, the pinned hash changes, and the template tests change.
- `crates/holo-docker/src/lib.rs`: the next-step log lines.
- `crates/holo/tests/cli.rs`: the next-step test.
- `README.md` and `openspec/specs/service-management/spec.md`.

**Existing stacks.** They deploy the same way, with the route off. `holo update` rewrites an unedited v2 file to v3, and Dockflare keeps:
- its data in `data_dir`;
- its `compose.local.yml` overrides;
- its service names.

The next `holo docker up` recreates `<name>` and `<name>-cloudflared`, because their configuration changes. Every tunnel route drops for a moment while cloudflared restarts.

**Migration note in the README.** Untuned services need no step. The note lists a check to make before the first v3 `up`, for the cases that need a hand-written override or tunnel rule (see design.md, Risks):
- a tunnel rule that already targets `<name>:5000`, which v3 makes reachable;
- a cloudflared override with `network_mode` or its own networks;
- a Dockflare override with its own `dockflare.*` labels, or with `holo.ingress: private` and `holo.port` from the old advice.
