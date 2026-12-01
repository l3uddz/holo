# Design

## Context

The terminal UI gets container facts from one host-wide `docker ps` query.
Its route column already displays a route kind and hostname.

## Goals and non-goals

Keep route detection in the `holo-docker` crate's `overview` module.
Keep route setup outside the overview.

## Decisions

Add `dockflare.enable` and `dockflare.hostname` to the fixed query format.
Reading both labels in that query avoids a Docker call per container.
The overview reads only the named fields and displays only the route kind
and hostname. It does not request all labels or print raw Docker output.

Use the holo route when its hostname is present. Otherwise, make a
`tunnel` route if Dockflare has an enabled route and a hostname. Pass this
route to the existing display.

## Risks and trade-offs

A row with a missing or extra tab field could shift label values. Require
eight fields, including empty ones, and test that malformed rows are skipped.
