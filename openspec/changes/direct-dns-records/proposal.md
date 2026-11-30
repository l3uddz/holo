# Proposal: DNS records for direct routes

## Why

A direct route only works once `<service>.<public_domain>` points at this host. Today the user creates that DNS-only record by hand in Cloudflare for every direct service, on every host, and deletes it by hand when the service goes away. Caddy gets no certificate until the record exists.

This is the second half of issue #6. The first half, `direct-routes`, wired the Caddy labels. This change is the only part of #6 that writes to the user's Cloudflare zone, so its rules aim to never change or delete a record that holo did not create for this stack.

## What Changes

- **`holo docker up` creates missing records.** For each direct route that holo wires, `up` creates a DNS-only `A` record (or `AAAA`, for an IPv6 `public_ip`) from `<service>.<public_domain>` to `public_ip`, unless a `CNAME` or a record of that type already holds the name. holo marks each record it creates with the comment `holo: stack=<stack> service=<service>`.
- **Switching between Caddy and Dockflare.**
  - Direct to tunnel: `up` deletes holo's record right before it starts the containers, so Dockflare can create its `CNAME` when the container starts. Dockflare does not retry until its next reconciliation.
  - Tunnel to direct: holo never changes Dockflare's `CNAME`, because it may belong to a rule that holo cannot see. `up` warns that the name still points at the tunnel, and says to delete the rule in Dockflare or wait for its grace period (8 hours by default). The first `up` after that creates the record.
  - A tunnel route whose name still holds an `A` or `AAAA` record that holo will not delete, such as one made by hand, gets a warning: Dockflare cannot create its `CNAME` until that record goes.
- **`holo docker up` and `down` delete records they no longer need.** A record is deleted only when all of these hold:
  - its comment is exactly this stack's marker;
  - the service is not labelled `holo.ingress: direct` in the configuration with every profile, and holo wires no direct route for it in this run;
  - no other registered stack has a service directory of that name;
  - the record is a DNS-only `A` or `AAAA` record named `<service>.<public_domain>`;
  - it points at `public_ip`.

  holo reads each record again right before it deletes it. `up` deletes the records of services in the active configuration right before it starts the containers, so Dockflare can create its `CNAME`, and the rest after the containers start; `down` deletes after the containers stop. A failed login or pull deletes nothing. A service that is disabled when its stack goes down loses its record; the records of services that are still direct stay.
- **holo never touches other records.** Records without holo's marker, with another stack's marker, or that point elsewhere are left alone. A service that moved to another stack on this host keeps its record, marked by the old stack, when its directory is named after the service. A name that points elsewhere gives a warning, because the route cannot reach this host.
- **DNS problems never fail a command.** Every Cloudflare error is a warning, except a 401 or 403 in a lookup or list for a stack without direct services, which logs at `debug`. `up` and `down` go on.
- **When holo manages records.** Only the `holo docker up` and `holo docker down` commands manage records, and only when all of these hold:
  - `public_domain` and `public_ip` are set;
  - a Cloudflare API token is available (`CLOUDFLARE_API_TOKEN` in holo's environment, else stored with `holo env`);
  - the stack directory name is plain ASCII;
  - the stack is registered, or no registered stack has its directory name.

  Otherwise holo sends no request. `holo docker config` and the deploy inside `holo docker access` never send a request to the DNS records.
- **The token needs one more permission.** The permission list that holo names in errors gains `Zone: DNS: Edit`. The same token serves `holo docker access` and DNS records.
- **The Caddy template and its next steps** say that holo creates the records, and how to create them by hand otherwise. The template's version goes to 2.

Commands, options, and preferences: none added or removed. `up` and `down` use the existing `public_domain` (`HOLO_PUBLIC_DOMAIN`) and `public_ip` (`HOLO_PUBLIC_IP`). Generated files: none added or removed. The managed Caddy file changes its comments only.

## Non-goals

- Updating a record when `public_ip` changes. holo warns that the record points elsewhere, and the user changes or deletes it.
- Records in another zone after `public_domain` changes. holo looks only in the zone of the current `public_domain`.
- Records for direct services that set their own `holo.caddy` labels. holo does not know their hostname, so it creates nothing for them, and keeps their marked record while they are direct.
- Records for tunnel routes. Dockflare manages those, and holo never changes them.
- Proxied records, or any record type besides `A` and `AAAA`.
- A preference to turn DNS management off. Without `public_ip` or a token, holo makes no change.
- Records after a stack directory is renamed. The old marker no longer matches, so the user deletes those records.
- Two hosts behind one public address with stacks of the same directory name. Their records cannot be told apart.

## Compatibility

Existing stacks deploy the same way. When holo does not manage DNS records, it runs the same `docker` commands as before. When it does, `up` and `down` also run `docker compose … --profile * config --format json`. A host with a token, `public_ip`, and `public_domain` now sends a few Cloudflare requests on each `up` and `down`, also for a stack without direct routes, so it can delete the records of a stack that has lost its last direct service. For such a stack, a 401 or 403 in the zone lookup or a list request is logged at `debug` only.

Existing tokens lack `Zone: DNS: Edit`. Then `up` warns for each stack with direct services that it could not manage the records, and deploys as before. The README gets a note to add the permission.

The managed Caddy file changes, so `holo update` rewrites it to version 2. Only comments change, so running services stay the same.

## Issue

Closes #6, together with `direct-routes`.
