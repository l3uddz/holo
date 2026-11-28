# Design

## Context

See proposal.md for the motivation and specs/ for the observable behaviour.

Today `crates/holo-docker` generates two files before each Compose command:
- `compose.auto.yml`, written by `compose.rs`;
- `compose.auto.labels.yml`, written by `labels.rs` from `docker compose --profile * config --services`.

`up` and `config` then read the resolved configuration once (`docker compose … config --format json`, in `Deployment::inspect`). They use it for the base-file network check and the bind-mount paths. The `stack-deployment` spec and the `docker.log` assertions in `crates/holo/tests/cli.rs` pin the exact `docker` commands that a stack without routes runs, so this change must not add or change any of them.

Facts this design relies on, checked with Compose v5.8.0 in a scratch directory, without starting containers:
- In `config --format json`, an undeclared network shows as `networks: {default: null}`, a service with its own networks lists only those, and `network_mode: host` has `networks: null`.
- A label in `compose.local.yml` replaces the same label from `compose.yml`, so `holo.ingress: none` there turns a route off.
- An unquoted `holo.port: 8080` resolves to the string `"8080"`.
- An override that adds a network to a service without `default` drops the implicit default, so holo must name `default` itself.

Dockflare: `public-default-bypass` and `authenticated-default` are its built-in Access policy IDs (its `state_manager.py` and docs). Labels in the form `dockflare.access.groups` override all other `dockflare.access.*` labels.

## Goals / Non-Goals

**Goals:**

- Zero extra `docker` commands and no new files for a stack without routes.
- One pure function from the resolved configuration and the preferences to the ingress file, so all routing rules can be unit-tested without a fake `docker`.

**Non-Goals:**

- Detecting whether a tunnel controller runs on the host. That moves to #5.
- Reading services behind inactive profiles. See Risks.

## Decisions

### A new module, `ingress.rs`, owns routing

`crates/holo-docker/src/ingress.rs` holds:
- the label names;
- the planning: resolved JSON plus settings, giving a list of routes and warnings;
- the rendering of `compose.auto.ingress.yml`;
- the write and remove helpers, like `labels.rs`.

Planning is split into small functions, each below a cognitive complexity of 10:
- read the intent;
- read the port;
- choose the target: a container name, `lan_ip` for host mode, or skip;
- choose the networks;
- build the labels.

`deploy.rs` only calls into it, and `compose::command` adds the file to the invocation. No new crate is needed.

Alternative: extend `labels.rs`. Rejected. The labels file comes from the service listing, before holo reads the resolved configuration, and it labels every service. Ingress needs the resolved labels and touches only some services.

### Reuse the existing resolved read

The ingress file is derived from the `config --format json` that `up` already runs in `prepare_host` and `config` already runs in `config`.

The order:
1. `generate()` removes any old ingress file, next to the labels file.
2. The read runs without the ingress file.
3. holo plans the routes and writes the file only when it has routes or networks to add.

`config` then runs `config --quiet` once more when it wrote the file. When `up` cannot read the configuration, it already warns and skips the host checks, and it now also skips routes. `down` only removes the file.

Alternative: switch the service listing to `--profile * config --format json` and derive both files from it. Rejected. It changes the first command of every stack and the labels tests, for no gain beyond profile coverage.

### Separate generated file, loaded last

`compose::command` appends `-f compose.auto.ingress.yml` after the labels file when it exists. This is the same pattern as the labels file, so the project name and the invocation of stacks without routes stay the same.

### A tunnel network with its own preference

The key in the file is always `holo_tunnel`, and its `name` is `tunnel_network` (default `holo_tunnel`). It is separate from `docker_network`:
- cloudflared reaches only the services that ask for a route;
- the Caddy issue (#6) can use a different network, so a proxy without Access never reaches private services.

`up` reuses its single `docker network ls` call for both names. It creates `tunnel_network` only when the ingress file declares it, with `holo.managed=true`, as for `docker_network`. The triggers are deliberately two:
- *the file was written* adds `-f compose.auto.ingress.yml` and the second `config --quiet`;
- *a service joins `holo_tunnel`* declares and creates the network.

So a stack whose only ingress service sets its own labels still gets the network it needs, and a host-mode-only stack creates none.

When `tunnel_network` equals `docker_network`, as on a host that runs cloudflared on its one shared network, the tunnel is the `default` key. holo then declares no second key. A test on a real host showed that Compose v5.8.0 starts such a container on the network once, but holo should not rely on that de-duplication. A service on the default network then needs no network entry, and one with only its own networks gets `default: {}`.

### Internal hostnames, and the route target

The maintainer's hosts reach containers across stacks as `<name>.internal`, set with `hostname:`. A test on that host showed two things on a user-defined network, with Docker Engine 29.10:
- Docker registers a container's hostname as a DNS name, so `whoami.internal` resolved from another Compose project;
- a container without that hostname did not resolve as `<name>.internal`.

So the `holo docker new` template sets `hostname: <name>.internal`, and `container_name` stays `<name>`.

holo does not add hostnames to existing services at deploy time. That would recreate their containers with a new hostname, which can break apps that use the hostname as their identity, such as Plex.

The route is `dockflare.service: http://<target>:<port>`. The target is the service's resolved `hostname` when it sets one, and otherwise the Compose service name, which Compose adds as a DNS alias on every network. Both resolve through `tunnel_network`. The hostname is `<service>.<public_domain>`, as agreed, so the service name must be a lowercase DNS label (`[a-z0-9]`, inner `-`, at most 63 characters). `holo docker new` accepts only such names, with or without ingress, and `ingress.rs` warns about hand-written services whose names are not.

### Unique service names across stacks

Every stack joins one `docker_network`, and tunnel services also share `tunnel_network`. A service name that two stacks use therefore resolves to both containers. This was confirmed on the maintainer's host. With the template's `container_name`, the second container would also fail to start. So names must be unique across registered stacks.

| Where | What holo does |
| --- | --- |
| `holo docker new` | Refuses the name, with an error that names the other stack. |
| `up` and `config` | Warn and continue, so existing stacks keep deploying. |
| Ingress planning | Gives a duplicate name no route. |

holo compares service directory names, which it can read from each registered stack without running `docker`. `holo docker new` makes them equal to the Compose service name.

The registry comes from `Config::stacks()`, and the current stack is excluded by its canonical path. The check reads only directory names, so it adds no `docker` command. If stacks ever get networks of their own, this rule can be relaxed for names that share no network.

### Host mode uses `lan_ip`

`network_mode: host` targets `http://<lan_ip>:<port>`. `lan_ip` is an explicit preference that every host can set. The alternative, Docker's `host-gateway`, would need `extra_hosts` on cloudflared, which only the #5 template could guarantee.

Other network modes (`service:…`, `container:…`, `none`, `bridge`) share or lack a namespace that holo cannot address, so holo warns and skips them.

### Own Dockflare labels win

Any resolved label that starts with `dockflare.` means the service manages its own routes, such as path rules. holo still attaches the tunnel network, because that is the part the service cannot easily do across stacks. It writes none of its labels.

### Logging and secrets

The resolved JSON can hold secrets, so it is parsed in memory and never logged, as today.

| Event | Level | What the line contains |
| --- | --- | --- |
| A route is wired | `info` | service, hostname, `public` or `private` |
| A route is skipped | `warn` | service and the reason, but no label values |
| `public_domain` is unset | `info` | one line per stack |
| `none` | `debug` | |

The ingress file holds only names that holo builds and the group preferences.

### `holo docker new` options

`lib.rs` adds `--public` and `--private` in one clap group and makes `--port` require that group. The group in turn requires `--port`. `scaffold.rs` renders the labels block only when ingress is given, so the template without options stays byte-identical.

## Risks / Trade-offs

- **[Two stacks use the same service name on the tunnel network]** → Both get the same hostname. A test on a real host confirmed that the alias then resolves to both containers. The README already asks for distinct service names across stacks. A service can set its own `dockflare.*` labels with a unique target.
- **[`holo docker new` refuses names it used to accept]** → Names with `_`, or that end with `-`, are now refused at creation. This only affects new services. Existing service directories with such names keep deploying, and only an ingress route for them is skipped, with a warning.
- **[A service behind an inactive profile asks for a route]** → It is not in the default resolved configuration, so it gets no route. holo never starts such services itself unless `COMPOSE_PROFILES` is set, and then the read includes them.
- **[Container networking]** → Tested on the maintainer's host with throwaway `holotest-*` containers and networks. No existing container was changed, and everything was removed afterwards. A client container on the tunnel network stood in for cloudflared. Results:
  - It reached a service in another Compose project by its service name.
  - It could not reach a service of that project that was not on the tunnel network.
  - It reached a `network_mode: host` service through `http://<lan_ip>:<port>`.

  Dockflare and cloudflared themselves were not exercised, and no Cloudflare route was created.
- **[An unknown group ID might fail open]** → If Dockflare applies no policy for an unknown `dockflare.access.groups` value, a typo in `dockflare_private_group` could publish a private service without Access. Dockflare's docs do not say what happens. Check this on the #5 test host before relying on private routes, and say in the README that the group must exist in Dockflare.
- **[`up` cannot read the configuration]** → It deploys without routes, so Dockflare removes the existing routes after its grace period (600 seconds by default). holo already warns in this case, and the same broken configuration usually also fails `docker compose up`.
- **[New defaults reach every docker command and plugin]** → They are three more `HOLO_*` variables. holo never sets a stack's own variables, so existing stacks are unaffected.

## Migration Plan

None. Stacks without `holo.ingress` run the same commands. To remove routes, set `holo.ingress: none` or remove the label. The next command removes the ingress file.
