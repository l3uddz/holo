# Design

## Context

See proposal.md - Why. The facts below shape the approach. Fable read them in the Dockflare v3.1.6 source; nothing ran against a live tunnel.

- **The ingress plan skips a service without `holo.ingress`.** It gives the service no route and no network, even when it has `dockflare.*` labels. When a service has both, its own labels win: holo plans no route, but it still adds the service to `tunnel_network`.
- **Listing `networks:` drops the implicit `default` network.** Then the ingress plan adds `tunnel_network` only. A controller that lists `default` keeps it.
- **`HOLO_PUBLIC_DOMAIN` is not exported while `public_domain` is unset.**
- **Dockflare routes its own container like any other.** Its upstream `docker-compose.yml` labels itself with `dockflare.service=http://dockflare:5000`. On the label path, it handles the Access application before the tunnel update and DNS.
- **Dockflare finds an Access policy by name.** Two cases publish the route without Access:
  - the policy is missing. `authenticated-default` is missing when Dockflare cannot read the account email, or when the one-time PIN login method is not set up;
  - an Access API call fails.
- **Compose merges the `labels` of `compose.local.yml` key by key.** So one override label wins over the template's. This was checked with Compose v5.8.0 during #28. It merges `networks` maps the same way, so a v2 override's networks for cloudflared add to the template's.
- **Dockflare's zone lookup skips a hostname that matches no zone** (Sol, `zone_resolver.py:88-112` in v3.1.6). When the zone list is unavailable and a default zone is set, the label path can accept the zone unchecked and add a tunnel rule. DNS creation then rejects a name outside the zone (`cloudflare_api.py:319-341`). For `public-domain-unset.invalid`, the worst case is a tunnel rule that no DNS record can ever point to, because `.invalid` cannot be registered.
- **`authenticated-default` is a Dockflare group ID.** Finding the group is not enough: creating the Access application can still fail while the tunnel rule and DNS go ahead (`access_manager.py:373-409`).

## Goals / Non-Goals

**Goals:**

- A route to Dockflare's UI that holo never turns on by itself.
- When turned on, the route uses Access, and other containers still cannot reach the UI.
- Template v3 keeps v2 services working after `holo update`, with no step from the user.

**Non-Goals:**

- No Rust logic for this route. The ingress plan, the override command and the template rewrite stay as they are. The change is template text, its version, two log lines and docs.

## Decisions

### Dockflare's own labels, not `holo.ingress`

The template sets `dockflare.enable`, `dockflare.hostname`, `dockflare.service` and `dockflare.access.groups` on `<name>`.

- **Rejected: `holo.ingress: private` with `holo.port: "5000"`.** holo would put Dockflare on `tunnel_network`, where every routed service could reach the UI. The route would also use `dockflare_private_group`.
- **Rejected: a special case in the ingress plan for the Dockflare service.** It would be code for one template, and it would still need the tunnel network or another network.

The route is invisible to holo: no route log line, and no `holo.ingress.hostname` label. The README says so.

### Off by default

`dockflare.enable: "false"` ships in the template. The labels are already in place, so the user cannot forget the Access group, and the opt-in is one label. Access on this route is best effort in Dockflare (see Context). If the route were on by default, an untuned install could publish the admin UI behind Dockflare's password only. That UI holds the Cloudflare API token, and it can read every container's environment through the proxy.

- **Rejected: on by default.** It breaks the rule that the UI gets no route unless the user adds one, and it fails open in the cases above.

### Pinned to `authenticated-default`

The Access group is a literal in the template. It does not use `${HOLO_DOCKFLARE_PRIVATE_GROUP}`.

- **Rejected: following `dockflare_private_group`.** A custom group may admit other people, or it may be mistyped. Either one puts the admin UI in front of the wrong people, or in front of everyone.

A user who wants another group sets `dockflare.access.groups` with `holo docker override`. Pinning narrows the risk; it does not close it.

### A fallback hostname, not `:?`

The hostname is `<name>.${HOLO_PUBLIC_DOMAIN:-public-domain-unset.invalid}`.

- **Rejected: `:?`.** After `holo update` rewrote the file, it would stop `up`, `config` and `down` for the whole stack on every host without `public_domain`, even with the route off. That breaks the rule that holo never fails a command over a route.
- **Rejected: `:-` with an empty fallback.** It gives the malformed hostname `dockflare.`.

`.invalid` is reserved (RFC 6761), so no Cloudflare zone matches it. A route turned on without `public_domain` cannot reach a real name (see Context). The name also says in Dockflare's log what is missing.

### cloudflared on `default` and `<name>_egress`

The template lists both networks for `<name>-cloudflared`. With `default` listed, the ingress plan keeps it and still adds `tunnel_network`, as for any controller. On `<name>_egress`, cloudflared resolves `<name>` and reaches port 5000.

- **Rejected: a new `<name>_ui` network.** `<name>_egress` holds only Dockflare today, and cloudflared already has a way out through `default`. A new network adds nothing.
- **Rejected: Dockflare on `default` or `tunnel_network`.** Other services could reach the UI.

Other services join neither `<name>_egress` nor `<name>_internal`, so they still share no network with Dockflare. Two exceptions are unchanged from v2. Redis and the socket proxy share `<name>_internal` with it. A container on the host's network reaches the published port at `127.0.0.1:5000`.

- **Rejected: joining `<name>_egress` only after the opt-in.** Compose has no conditional network, and `holo docker override` edits labels and environment only. The opt-in would need a second, hand-written step. Instead, the README gives a check before the first v3 `up` (see Risks).

### Where the change lives

- `crates/holo-docker/src/templates/dockflare.yml`: the labels, the networks and the comments. The `ports` comment loses the `holo.ingress: private` advice and names the override command.
- `crates/holo-docker/src/scaffold.rs`: `Template::Dockflare.version()` goes to 3, and the hash pinned in `template_versions_match_their_text` changes. The template tests change: the "no `default:`" check moves to the `<name>` service block, and new checks cover the labels and cloudflared's networks.
- `crates/holo-docker/src/lib.rs`: `dockflare_next_steps` gains a seventh line. It names `holo docker override <name> --label dockflare.enable=true` and `holo docker up`, and points to the README's security notes.
- No new module or crate.

### Secrets

The change adds no secret. The template names no token, and the new log line names commands only. The README tells the user to check the route in a private browser window, not with a command that prints headers or cookies.

## Risks / Trade-offs

- **[Access fails open when its policy is missing or an API call fails]** → Mitigations:
  - the route is off by default;
  - the README gives the check: a private window must land on the Access login;
  - the README tells the user to keep Dockflare's password login;
  - the README makes a wildcard Access application for the zone a step before the opt-in, with a check that no more specific application covers the hostname.
- **[`holo update` and `up` recreate `<name>` and cloudflared]** → Every tunnel route drops for a moment. The README notes it in the upgrade text.
- **[A tunnel rule that already targets `http://<name>:5000`]** → v3 gives cloudflared a path to that origin even with the label off. Such a rule exists only from the old advice or by hand. With the old advice, cloudflared already reached Dockflare in v2 over `tunnel_network`. A rule made by hand could not connect in v2, and starts to work in v3. The README's check before the first v3 `up` asks the user to list the tunnel's public hostnames and delete any rule to `<name>:5000`.
- **[v2 overrides that v3 changes]** → `holo update` keeps `compose.local.yml` byte for byte, and Compose merges it over the new template:
  - a cloudflared override with `network_mode` now fails Compose, because `networks` and `network_mode` exclude each other;
  - a cloudflared override with its own networks now also gets `default` and `<name>_egress`;
  - a Dockflare override with `dockflare.enable: "true"` and indexed routes (`dockflare.0.hostname`) now also gets the template's root route;
  - a Dockflare override with the singular `dockflare.access.group` now loses to the template's plural `dockflare.access.groups`;
  - a Dockflare override with `holo.ingress: private` now gets no holo route, because the template's own `dockflare.*` labels win, but it stays on `tunnel_network`.

  The README's migration note lists these cases, with the fix for each. holo does not detect them. They need a hand-written override of Dockflare or cloudflared, the only v2 install is the maintainer's test host, and a check would be code for one template. The existing end-to-end test `update_rewrites_old_template_files` already shows that the rewrite keeps `compose.local.yml`, keeps the service name `tunnel`, and runs no `docker`. holo update never touches `data_dir`.
- **[Deleting the route in Dockflare's UI does not stop it, and a restart can bring it back]** → In external mode, Dockflare's delete handler removes DNS and the Access application, but not the tunnel's ingress rule (`web/routes.py:1245-1289` in v3.1.6). Dockflare also keeps the rule in its saved state: after a restart, its startup scan can start the grace period again, and a tunnel update during that period can publish the rule again (`main.py:241-277`, `reconciler.py:735-751`, `tunnel_manager.py:44-55`). holo cannot start Dockflare without cloudflared, because `holo docker up` takes no service. So the README's immediate stop relies on Access, not on beating Dockflare's state:
  1. `docker stop <name>`, so the route reaches nothing, and keep it stopped;
  2. turn the label off;
  3. in Cloudflare, fix or delete any application that bypasses Access for the hostname, so the wildcard application applies, then delete the public hostname and any DNS record left;
  4. `holo docker up`, and check that the hostname gives the Access login or nothing, never the UI.
- **[A group in Dockflare does not prove that Cloudflare protects the hostname]** → Dockflare keeps its group even when the Access API call for the route fails (`access_manager.py:511-559`). The README therefore makes a wildcard Access application for `*.<domain>` a step before the opt-in, not an optional backstop. Cloudflare then asks for a login on any first-level subdomain without its own application. A more specific application wins, so the README also has the user check that none covers the UI's hostname or paths. Dockflare looks up applications by exact domain (`access_manager.py:113-137`), so it leaves a standalone wildcard application alone, unless the user gives Dockflare a wildcard route for the same domain; the README forbids that. The wildcard also changes access for other first-level subdomains without their own application, which the README says. The private-window check stays after the opt-in.
- **[Dockflare republishes a rule from its source]** → A tunnel rule deleted in Cloudflare comes back from a manual rule in Dockflare or from a container's labels (`reconciler.py:480-511`, `tunnel_manager.py:222-258`). The migration check tells the user, while v2 still runs, to remove a rule to `<name>:5000` at its source and apply it with `up`, to wait until Dockflare drops it, and then to delete any entry left in the tunnel's public hostnames. A user who cannot wait sets up the wildcard Access application first.
- **[Docker Engine before 28.0.0 exposes loopback ports to Layer 2 peers]** → The README's Limits name Docker Engine 28.0.0 or a host firewall for a host-only UI. The spec scenario for the loopback binding assumes Engine 28.0.0 or newer.
- **[Access is not in place when the route goes live]** → The README makes Access a precondition. Before the opt-in, the user checks in Dockflare's UI that the group `authenticated-default` exists and admits their email. After the opt-in, they make the private-window check. If it fails, they follow the procedure for an immediate stop above. Turning the label off alone leaves the route up for the grace period.
- **[A reused hostname]** → The first run can adopt an earlier Access application, or a route left in the tunnel. The README says to remove the old `<name>.<domain>` hostname from the tunnel before reusing it with an empty data directory.
- **[The route stays up for a while after it is turned off]** → Dockflare deletes it only after its grace period: 28800 seconds (8 hours) in the setup wizard unless changed. For an immediate stop, the README gives the procedure above.
- **[The token permission names drift between Dockflare versions]** → The README lists the names that the v3.1.6 README gives, and links to Dockflare's README as the source.
- **[A route turned on without `public_domain`]** → The hostname cannot match a zone, and no DNS record can point to it (see Context). The README and the next-step lines set `public_domain` before the opt-in.

## Migration Plan

1. Before updating, the user makes the README's check: no tunnel rule to `<name>:5000`, and none of the override cases listed under Risks.
2. `holo update` rewrites unedited v2 Dockflare files to v3, as for every template version.
3. The next `holo docker up` recreates `<name>` and `<name>-cloudflared`. The route stays off.
4. To turn it on, the user first adds a wildcard Access application for the zone in Cloudflare, and checks the Access group in Dockflare's UI. Then they run `holo docker override <name> --label dockflare.enable=true` and `holo docker up`, and make the private-window check.
5. To turn it off, the user removes the label (`holo docker override <name> --unset-label dockflare.enable`) and runs `holo docker up`. Dockflare removes the route after its grace period. For an immediate stop, they follow the README's procedure under Risks, not Dockflare's delete button.

There is no rollback to v2: `holo update` never installs an older template.
