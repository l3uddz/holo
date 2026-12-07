## Context

A controller is a container labelled `holo.ingress.controller: tunnel` or `direct` (cloudflared, Caddy). Since #496, routed services of stack `<s>` join `--internal` networks `<tunnel_network>_<s>` and `<direct_network>_<s>`, and controllers must be on each of them.

Before this change, holo used two paths. `up` of a routed stack connected existing controllers live. `up` of the controller's stack also listed every discovered network in its generated ingress file. The second path is what recreated the controller.

### Facts verified against Docker Compose v5.8.1 source

- `pkg/compose/reconcile.go`, `mustRecreate`: Compose recreates a container when its configuration hash, image digest, or image volume digest changes, or when `hasNetworkMismatch` reports a mismatch.
- `hasNetworkMismatch` loops only over the networks the service lists and asks whether the container is connected to each. A container connected to more networks is not a mismatch.
- `pkg/compose/down.go`, `ensureNetworksDown`: `down` skips every external network, whatever its labels. A `com.docker.compose.project` label on an external network that holo creates is therefore never removed by `docker compose down`.

## Goals / Non-Goals

Goals: adding a routed stack never recreates a controller; a recreated controller still ends up on every per-stack ingress network in the same `up`; a controller leaves the network of a stack that is no longer registered, as it did when Compose recreated it from a regenerated file; holo-created stack networks carry Compose's project label.

Non-goals: relabelling existing networks; labelling link networks; guarding against someone running `docker compose up` by hand for the controller stack.

## Decisions

### 1. Controllers get no entry in the ingress file

`ingress::plan` declares only the stack's own ingress networks used by its routed services. `ControllerNetworks` and the controller wirings are removed. A controller in a stack with routed services also gets no entry; `up` connects it like any other.

Alternative considered: keep declaring the networks and accept the recreate. Rejected: each new routed stack would drop every route of that kind on the next `up --all`.

### 2. Attach before and after `docker compose up -d`

`Deployment::controller_targets` builds, per kind, this stack's own ingress network (when its services join it) plus, when this stack declares a controller of that kind, every registered stack's existing managed network of that kind (one `docker network ls` with the `holo.managed` and `holo.ingress.network` filters). Before `up -d`, holo connects existing controllers to every target. After `up -d`, holo runs the same step for the kinds this stack declares, because Compose may have created or recreated the controller. It also runs it when `up -d` fails, unless holo was interrupted, since Compose may have recreated the controller before another service failed. Each step runs one `docker ps -a --filter label=holo.ingress.controller=<kind>` per kind and skips containers already on the network or in `host`, `none`, or shared namespace mode. A failed `docker ps` or `docker network connect` warns and does not fail `up`. A failed discovery fails `up` before `pull`.

Before `up -d`, holo also detaches the stack's controllers from each managed network of that kind whose `holo.stack` label names a stack that is not registered, with `docker network disconnect`. It reads the label, not the name, so a registered stack's network under an earlier prefix stays attached. Before this change, Compose dropped such a network when it recreated the controller from a regenerated file. Live detach keeps that result without a recreate. The pass after `up -d` only attaches, because a created or recreated controller never has such a network.

Attaching before `up -d` keeps a controller that is not recreated on its networks the whole time. Attaching after covers a new or recreated container. Its routes come back within the same `up`.

### 3. Compose project label on stack networks

`ensure_networks` adds `--label com.docker.compose.project=<project>` to the stack default network and to the stack's own ingress networks it creates. The project name comes from the resolved configuration that `prepare_host` read. When `up` skipped the host checks, there is no project name and holo leaves the label out. Link networks get none. The constant lives in `compose.rs` as `PROJECT_LABEL`.

## Risks / Trade-offs

- A controller recreated for another reason (a new image or template) is off the per-stack networks between its start and holo's second attach. Routes are down during a recreate anyway, and the gap is one `docker ps` and a few `docker network connect` calls.
- The first `up` of a controller stack after upgrading from 0.22.0 recreates the controller once, because its generated file loses the networks. holo then attaches it again in the same `up`.
- `holo docker config` on a controller stack no longer shows which networks the controller will join.
