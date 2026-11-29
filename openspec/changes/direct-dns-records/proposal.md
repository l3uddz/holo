# Proposal: DNS records for direct routes

## Why

A direct route only works once `<service>.<public_domain>` points at this host. Today the user creates that DNS-only record by hand in Cloudflare for every direct service, on every host, and deletes it by hand when the service goes away. Caddy gets no certificate until the record exists.

This is the second half of issue #6. The first half, `direct-routes`, wired the Caddy labels. This change is the only part of #6 that writes to the user's Cloudflare zone, so its rules aim to never change or delete a record that holo did not create for this stack.

## What Changes

- **`holo docker up` creates missing records.** For each direct route that holo wires, `up` creates a DNS-only `A` record (or `AAAA`, for an IPv6 `public_ip`) from `<service>.<public_domain>` to `public_ip`, when no record at that name points somewhere already. holo marks each record it creates with the comment `holo: stack=<stack> service=<service>`.
- **`holo docker up` deletes records it no longer needs.** It deletes a record only when all of these hold: the comment is exactly this stack's marker for a service, that service is not labelled `holo.ingress: direct` in the resolved configuration, the record is an `A` or `AAAA` record named `<service>.<public_domain>`, and it points at `public_ip`.
- **`holo docker down` deletes the records of services that are no longer direct.** It applies the same delete rule, so a service that is disabled when its stack goes down loses its record. The records of services that are still direct stay. To know which services are direct, `down` now reads the resolved configuration, but only when holo manages DNS records.
- **holo never touches other records.** A record without holo's marker, with another stack's marker, or that points elsewhere, is left alone. A record at a route's name that points elsewhere gives a warning, because the route cannot reach this host.
- **DNS problems never fail a command.** Every Cloudflare error is a warning, and `up` and `down` go on.
- **When holo manages records.** Only on `up` and `down`, and only when `public_domain` and `public_ip` are set and a Cloudflare API token is available (`CLOUDFLARE_API_TOKEN` in holo's environment, else stored with `holo env`). Otherwise holo sends no request. `holo docker config` never sends one.
- **The token needs one more permission.** The permission list that holo names in errors gains `Zone: DNS: Edit`. The same token serves `holo docker access` and DNS records.
- **The Caddy template and its next steps** say that holo creates the records, and how to create them by hand otherwise. The template's version goes to 2.

Commands, options, and preferences: none added or removed. `up` and `down` use the existing `public_domain` (`HOLO_PUBLIC_DOMAIN`) and `public_ip` (`HOLO_PUBLIC_IP`). Generated files: none added or removed. The managed Caddy file changes its comments only.

## Non-goals

- Updating a record when `public_ip` changes. holo warns that the record points elsewhere, and the user changes or deletes it.
- Records in another zone after `public_domain` changes. holo looks only in the zone of the current `public_domain`.
- Records for direct services that set their own `holo.caddy` labels. holo does not know their hostname, so it creates nothing for them, and keeps their marked record while they are direct.
- Records for tunnel routes. Dockflare manages those.
- Proxied records, or any record type besides `A` and `AAAA`.
- A preference to turn DNS management off. Without `public_ip` or a token, holo makes no change.

## Compatibility

Existing stacks deploy the same way: holo runs the same `docker` commands on `up`, and on `down` when it does not manage DNS records. When it does, `down` also runs `docker compose … config --format json` before it stops the containers. A host with a token, `public_ip`, and `public_domain` now sends a few Cloudflare requests on each `up` and `down`, also for a stack without direct routes, so it can delete the records of a stack that has lost its last direct service. For such a stack, a failed request is logged at `debug` only.

Existing tokens lack `Zone: DNS: Edit`. Then `up` warns for each stack with direct services that it could not manage the records, and deploys as before. The README gets a note to add the permission.

The managed Caddy file changes, so `holo update` rewrites it to version 2. Only comments change, so running services stay the same.

## Issue

Closes #6, together with `direct-routes`.
