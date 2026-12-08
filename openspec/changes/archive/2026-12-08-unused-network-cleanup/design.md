# Design

## Context

holo creates three kinds of network itself, with `docker network create`,
and declares them `external: true` in its generated Compose files, so Compose
never creates or removes them:

- the stack default network `<docker_network>_<stack>`, labelled
  `holo.managed=true`, `holo.stack=<stack>` and the Compose project label;
- link networks `<docker_network>_link_<link>`, labelled `holo.managed=true`
  and `holo.link=<link>`, shared by every stack that joins `<link>`;
- ingress networks `<tunnel_network>_<stack>` and `<direct_network>_<stack>`,
  labelled `holo.managed=true`, `holo.ingress.network=<kind>`,
  `holo.stack=<stack>` and the project label. The infra controllers join
  them with `docker network connect`.

Compose can't own a link network: two Compose projects share it, and the
project that owned it would remove it on `down` while the other project still
uses it. So holo has to remove these networks itself.

`up` of a stack with controllers already finds the ingress networks whose
`holo.stack` names no registered stack, and detaches the controllers from them
(`discover_kind` in `deploy.rs`). Nothing removes those networks afterwards.

The infra templates put no service on the stack default network, so
`holo_infra` normally has no container even while `infra` is up.

## Goals / Non-Goals

**Goals:**

- Remove link networks and the networks of unregistered stacks once nothing
  uses them, without a new command or preference.
- Never strand a container: never remove a network that a stopped or created
  container still names.
- Never fail `up` or `down` because of the cleanup.

**Non-Goals:**

- Removing a registered stack's own networks on `down`. `holo_infra` would be
  removed and created again on every run, and the controllers keep the
  ingress networks in use anyway.
- Resolving the Compose configuration of other stacks to find out which links
  they declare.
- Touching networks without holo's labels, or with names that the current
  network preferences would not give.

## Decisions

### Decide from containers, not from other stacks' configuration

holo removes a candidate when no container, in any state, names it in
`docker ps -a --format {{.Networks}}`. It does not ask whether another
registered stack still declares the link.

- A stack that is down but still declares the link loses the network. This is
  harmless: its next `up` creates the network again before Compose starts the
  containers (`ensure_networks`).
- Resolving every registered stack on each `up` and `down` would be slow, and
  one stack that fails to resolve would stop the cleanup for good.

`docker network rm` alone is not enough, and neither is `docker network
inspect`. Both see only the endpoints of running containers. A stopped
container keeps its network in its configuration, and its next `docker start`
fails when the network is gone. `docker ps -a` lists stopped and created
containers with their networks. A check on a host with an exited container
showed its network in `{{.Networks}}`.

### Match the exact name

A network is a candidate only when its name equals the name that holo's
current preferences give it from its labels:

- `holo.link=<link>` → `networks::link_docker_name(docker_network, link)`;
- `holo.stack=<stack>` (not registered) and no `holo.ingress.network` →
  `networks::stack_default(config, stack)`;
- `holo.stack=<stack>` (not registered) and `holo.ingress.network=<kind>` →
  `networks::stack_ingress(config, stack, kind)`.

This follows the rule that holo finds networks by exact name, never by
pattern. It also keeps holo away from the networks of another holo user on the
same Docker daemon who uses other prefixes. The cost: after the user changes
`docker_network`, `tunnel_network` or `direct_network`, the networks with the
old prefix stay, and the docs keep `docker network rm` for them.

A disabled stack is still registered (`config.stacks()`), so its networks are
never candidates.

### One sweep per command, after every stack

`deploy_and_offer` in `crates/holo-docker/src/lib.rs` runs the sweep once,
inside `interrupt::run`, after `each` has acted on every selected stack, for
both `up` and `down`. When a stack fails, `each` returns its error first and
the sweep does not run. The next successful command cleans up.

One sweep per command needs one listing, and it runs after `up` of `infra`
has detached the controllers from the ingress networks of removed stacks. A
link network that a stack wired in this run already has that stack's
containers on it. A link of a service behind an inactive profile is never
wired, because `up` reads the configuration of the active profiles.

### Commands

1. `docker network ls --filter label=holo.managed=true --format
   {{.Name}}\t{{.Label "holo.stack"}}\t{{.Label "holo.ingress.network"}}\t{{.Label "holo.link"}}`
2. Only when there is a candidate: `docker ps -a --format {{.Networks}}`.
   `{{.Networks}}` joins the names with commas. Docker network names can't
   hold a comma.
3. For each unused candidate: `step!("removing unused docker network
   <name>")`, then `docker network rm <name>`.

holo runs them with `Cmd` and the environment of `config.exports()`, as the
other `docker` calls do, from the first selected stack's folder. Nothing in
this output or these arguments is a secret.

### Failure handling

A failed listing or removal logs `warn!` with the error and goes on to the
next network. The sweep returns an error only when holo was interrupted
(`interrupt::before_recovery`), so Ctrl-C still stops the command. Docker
refuses to remove a network with an active endpoint, so a container that
starts between the listing and the removal makes `docker network rm` fail with
a warning, not break the container.

### Module

A new module `crates/holo-docker/src/cleanup.rs`:

- `candidates(config, rows) -> Vec<String>`: pure, parses the listing and
  applies the name rule.
- `unused(candidates, ps_output) -> Vec<String>`: pure, drops every candidate
  that a container names.
- `remove_unused(config, dir) -> Result<()>`: runs the commands, logs and
  warns. Each function stays below cognitive complexity 10.

`AGENTS.md` gets a line for the module.

## Risks / Trade-offs

- A container started by hand on a link network after the listing → Docker
  refuses the removal of a network with an active endpoint, and holo warns.
  Two holo commands at the same time are out of scope, as before.
- A stack that is down loses its link network → its next `up` creates it
  again. A stopped container keeps the network, so only a stack without
  containers loses it.
- Networks with an old prefix stay → documented, removed by hand.
