# Networks

How holo isolates stacks on Docker networks, when to link services across stacks,
and when to ask the user first.

## How holo isolates networks

- **Stack default network (`<docker_network>_<stack>`, default `holo_<stack>`):**
  Every registered stack gets its own bridge network with normal outbound
  internet access. Services in the same stack that set no `networks:` join it
  automatically and reach each other by service name or `<service>.internal`.
  Services in other stacks cannot reach them.
- **Per-stack ingress networks (`<tunnel_network>_<stack>` and
  `<direct_network>_<stack>`, default `holo_tunnel_<stack>` and
  `holo_direct_<stack>`):** Created only when a stack has routed services, and
  created with `--internal` (no outbound route). Services keep internet access
  through their stack default network. Controllers (`cloudflared` and `caddy`)
  attach to each routed stack's ingress network automatically, so routed
  services in different stacks cannot reach each other.
- **Cross-stack link networks (`<docker_network>_link_<name>`, default
  `holo_link_<name>`):** Created with `--internal` only when services declare
  the `holo.networks` label. Only the services carrying the same link name can
  reach each other across stacks.

## Decide which option to use, and when to ask the user

1. **Services that work together (for example an app and its database):** Put
   them in the same stack and leave out `networks:`. They share
   `<docker_network>_<stack>` automatically. Do not add `holo.networks`.
2. **Choosing which stack a new service goes into:** Put host-wide controllers
   (`dockflare`, `caddy`, `autoheal`) in `infra` only. For any app service, if
   more than one non-infra stack exists (`holo stack ls`), or if separating
   trust boundaries matters (for example internet-facing apps vs internal
   tools), **ask the user** which stack to use or whether to create a new stack
   with `holo stack new <name>`.
3. **Connecting two services in different stacks:** Use `holo.networks` only
   when two specific services must talk across stacks without merging those
   stacks. **Always ask the user before adding a `holo.networks` link**, naming
   both services, both stacks, and the proposed link name (for example
   `postgres` for `holo_link_postgres`). Use one narrow link name per
   relationship instead of one shared catch-all link.
4. **Exposing a service outside the host:** **Always ask the user** which
   `holo.ingress` kind a new service needs (`public`, `private`, `direct`, or
   `none`) and which container port to route, unless they already told you. Run
   `holo agent routes` for route setup.
5. **Private helper container inside one service folder:** If a helper (such as
   a service-private database) should not be reachable by other services in the
   same stack, put it on a service-local `internal: true` network inside that
   service's `compose.yml`.

## Add or remove a cross-stack link

Add the `holo.networks` label to both services that should share the link:

```yaml
services:
  postgres:
    labels:
      holo.networks: "postgres"
```

- Multiple links use commas: `holo.networks: "postgres,redis"`.
- Link names must be 1 to 63 lowercase ASCII letters, digits, `_`, or `-`,
  starting with a letter or digit.
- To set a link on this host only without editing `compose.yml`, use
  `holo docker override <service> --label holo.networks=postgres`.
- To turn off links from `compose.yml` on this host, use
  `holo docker override <service> --label holo.networks=none`.
- After editing, run `holo docker config <stack>` for each affected stack, and
  deploy with `holo docker up <stack>` only when the user asks.
- Once no container uses a link network, in any state, the next
  `holo docker up` that deploys a stack, or `holo docker down`, removes it.
  The same goes for the networks of a stack removed with
  `holo stack rm <name>`, unless a registered stack uses the same name for
  one of its own networks.

## Never

- Never declare `holo_<stack>`, `holo_tunnel_<stack>`, `holo_direct_<stack>`,
  or `holo_link_<name>` by hand in `compose.yml` or `compose.local.yml`. holo
  writes `.compose.auto.yml`, `.compose.auto.networks.yml`, and
  `.compose.auto.ingress.yml`.
- Never run `docker network create` or `docker network connect` by hand for
  holo-managed networks. Never run `docker network rm` for a network that
  holo still uses. holo keeps an unused network whose name the current
  `docker_network`, `tunnel_network` and `direct_network` preferences would
  not give it, such as one with an old prefix. Ask the user before removing
  such a network with `docker network rm <network>`.
- Never set `caddy_ingress_network` by hand. holo stamps it on each
  direct-routed service.
- Never set `docker_network`, `tunnel_network`, and `direct_network` to the
  same value. All three prefixes must be distinct.
- Never add `holo.networks` to a service with `network_mode` (such as `host`);
  holo warns and skips it.

## Check

- `holo docker config <stack>` checks `holo.networks`, checks for network name
  collisions across stacks, writes `.compose.auto.networks.yml` and
  `.compose.auto.ingress.yml`, and validates them with Compose. Fix every error
  and warning.

Details: https://l3uddz.github.io/holo/networks.html
