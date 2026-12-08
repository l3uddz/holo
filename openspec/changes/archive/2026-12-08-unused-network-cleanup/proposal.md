# Proposal

## Why

holo creates its networks outside Compose and marks them `external`, so
Compose never removes them. Today nothing removes them: a link network stays
after the last service drops its `holo.networks` label, and the default and
ingress networks of a stack stay after `holo stack rm`. The docs tell the user
to run `docker network rm` by hand. These leftovers also use up Docker's
address pools, which fit only about 31 bridge networks by default.

There is no GitHub issue for this change.

## What Changes

- After `holo docker up` and `holo docker down` finish every selected stack,
  holo removes the unused networks that it made. A network is a candidate
  when it carries `holo.managed=true` and one of these:
  - a `holo.link` label: a link network;
  - a `holo.stack` label that names no registered stack: the default or
    ingress network of a removed stack.
- holo removes a candidate only when no container uses it, in any state
  (running, stopped, or created), and only when its name is the exact name
  that holo's network preferences give it from its labels.
- A failed listing or removal logs a warning. It never fails `up` or `down`.
- `down` still keeps the stack's own default and ingress networks.
- The docs no longer tell the user to remove these networks by hand.

No command, option, preference, or generated file is added, changed, or
removed. Existing stacks deploy the same way. The only difference is that
leftover networks disappear after the next `up` or `down`. A network that
holo created before it added these labels has no labels and stays. No
migration note is needed.

### Non-goals

- Removing a registered stack's own default or ingress networks on `down`.
  The stack usually comes back up, and the infra controllers stay attached to
  its ingress networks.
- Removing a registered stack's ingress network after its last route goes
  away. The controllers stay attached to it, so it is never unused.
- Removing networks that holo did not label, such as networks from older
  holo versions, from other tools, or from a `docker_network`, `tunnel_network`
  or `direct_network` value that the user has since changed.
- Removing volumes or images. holo creates no volumes, and `up` already
  removes the images it replaced.
- A new command or preference to turn the cleanup off.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: `up` and `down` remove the unused networks that holo
  made, and `down` no longer runs "no `docker network` command".

## Impact

- `crates/holo-docker`: a new module for the cleanup, with a pure function
  that picks the networks to remove, called once from `deploy_and_offer` in
  `lib.rs` after every stack.
- Tests: the fake `docker` scripts and the pinned `docker.log` sequences in
  `crates/holo/tests/cli.rs`, `images.rs` and `dns.rs`, and a new real-Docker
  test in `crates/holo/tests/docker_real.rs`.
- Docs: `docs/networks.md`, `docs/deploy.md`, the agent topic
  `crates/holo-agent/topics/networks.md`, and the layout in `AGENTS.md`.
