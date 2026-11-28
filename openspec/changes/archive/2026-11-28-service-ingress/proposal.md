# Proposal

## Why

A service that should be reachable through a Cloudflare tunnel needs Dockflare labels, a hostname, an Access group, and a network that cloudflared can reach. Writing these by hand in every service is repetitive and easy to get wrong. The same shared service may need a route on one host and none on another. holo already knows the host's domain and generates per-service Compose files, so it can wire the route from one intent label.

This change delivers GitHub issue #4. It builds on the per-service `compose.local.yml` from #3.

## What Changes

- A service states its intent with two labels in its own Compose file:
  - `holo.ingress`: `public`, `private` or `none`;
  - `holo.port`: the container port.
- On `holo docker up` and `holo docker config`, holo reads the resolved configuration it already reads today. For each service that asks for `public` or `private` and that holo can route, it writes a new generated file, `compose.auto.ingress.yml`, with:
  - the Dockflare labels: `dockflare.enable`, `dockflare.hostname` (`<service>.<public_domain>`), `dockflare.service` and `dockflare.access.groups`. `dockflare.service` is `http://<hostname>:<port>`, using the container's own `hostname` when the service sets one, such as `web.internal`, and the Compose service name otherwise;
  - the service attached to a host-wide tunnel network, while it keeps its default network;
  - the label `holo.ingress.hostname`, which records the route on the container.
- `public` uses the Access group from `dockflare_public_group`, and `private` uses the one from `dockflare_private_group`. `none` turns the route off, for example in a host's `compose.local.yml`.
- A service on `network_mode: host` is routed to `http://<lan_ip>:<port>` and gets no extra network.
- holo skips a service, deploys it without a route, and logs why, in these cases:
  - the service sets its own `dockflare.*` labels, in which case holo still attaches the network;
  - `public_domain` is unset;
  - the port or value is invalid;
  - the service name is not a valid hostname label;
  - the service uses another `network_mode`;
  - `lan_ip` is missing for a host-mode service.

  A route problem never fails the command.
- `holo docker up` creates the tunnel network when a service joins it and the network is missing. `holo docker config` validates again with the ingress file when it wrote one.
- Compose commands add `-f compose.auto.ingress.yml` after the labels file when that file exists.
- New preferences, exported as `HOLO_*` variables:

  | Key | Variable | Default |
  | --- | --- | --- |
  | `tunnel_network` | `HOLO_TUNNEL_NETWORK` | `holo_tunnel` |
  | `dockflare_public_group` | `HOLO_DOCKFLARE_PUBLIC_GROUP` | `public-default-bypass` |
  | `dockflare_private_group` | `HOLO_DOCKFLARE_PRIVATE_GROUP` | `authenticated-default` |

  The two group defaults are Dockflare's built-in Access policies.
- Service names must be unique across registered stacks, because all stacks share `docker_network` and `tunnel_network`. A test on a real host showed that two stacks with the same service name on one network make the name resolve to both containers.
  - `holo docker new` refuses a name that another registered stack uses.
  - `up` and `config` warn about a duplicate name in existing stacks and keep deploying.
  - A duplicate name gets no tunnel route.
- `holo docker new` accepts only names that are lowercase DNS labels (letters, digits and inner `-`, at most 63 characters). It no longer accepts `_`, so every new service has a valid `<name>.internal` hostname and route hostname. Existing service directories are not checked or changed.
- The `holo docker new` template sets `hostname: <name>.internal` instead of `<name>`, so containers reach each other across stacks as `<name>.internal`, the convention the maintainer's hosts already use. Docker registers a container's hostname as a DNS name on its networks.
- `holo docker new` gains `--public` or `--private` together with `--port <port>`. They write `holo.ingress` and `holo.port` into the new service's template. Without these options, the template stays as it is.
- README: a section on tunnel ingress, the new preferences, and an updated roadmap entry. `openspec/config.yaml`: the project context describes the agreed ingress model.

## Non-goals

- `direct` routes through Caddy and their DNS records. That is #6. Until then, `direct` and any other unknown value deploy without a route and log a warning.
- Running or configuring Dockflare and cloudflared. That is #5.
- A warning when no tunnel controller runs on the host. It needs a `holo.ingress.controller` label that only the #5 template sets, so it moves to #5.
- Showing routes in `holo docker ls`.
- Hostnames other than `<service>.<public_domain>`, public and private routes on one container, and path-level rules. A service that needs these sets its own `dockflare.*` labels.

## Capabilities

### New Capabilities

- `service-ingress`: how a service's `holo.ingress` and `holo.port` labels become a tunnel route. This covers the generated ingress file, the Dockflare labels, the tunnel network, host-mode services, and the cases that skip a route.

### Modified Capabilities

- `host-preferences`: three new keys with defaults, their validation, and their export to `docker` and plugins.
- `compose-generation`: the Compose invocation adds `compose.auto.ingress.yml` when it exists.
- `stack-deployment`: `up` and `config` warn about service names that another registered stack uses; `up` uses the ingress file and creates the tunnel network when the file declares it, and `config` validates again with the ingress file.
- `service-management`: new service names must be lowercase DNS labels and unique across registered stacks, the template's hostname becomes `<name>.internal`, and `holo docker new` takes `--public`, `--private` and `--port`.

## Impact

- **Code:**
  - `crates/holo-config/src/key.rs` for the new keys;
  - `crates/holo-docker`: a new `ingress.rs` module, plus `deploy.rs`, `compose.rs`, `scaffold.rs` and `lib.rs`.
- **Tests:**
  - unit tests in `key.rs`, `ingress.rs` and `scaffold.rs`;
  - end-to-end tests in `crates/holo/tests/cli.rs` with a fake `docker` that returns a service with `holo.ingress`.
- **Docs:** README.md, AGENTS.md (the new module), and `openspec/config.yaml`.
- **Compatibility:**
  - **Unchanged:** a stack whose services set no `holo.ingress` runs the same `docker` commands and generates the same files as today. Existing services keep their hostnames; only services created by `holo docker new` after this change get `<name>.internal`. The NUC-style stacks that set their own `dockflare.*` labels without `holo.ingress` are among these.
  - **What every stack sees:**
    - `docker` and plugins receive three more `HOLO_*` variables;
    - `holo config` lists three more keys.

    No stack's own variables change.

  - **For `holo docker new`:** names with `_` or a trailing `-` are refused from now on. holo has no users yet, so this is not marked as a breaking change, and no existing stack needs a migration.
