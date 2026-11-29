## Why

Dockflare publishes routes under `public_domain`, so a Dockflare service without a domain does nothing useful. Template version 3 still allowed it, with a placeholder hostname, and shipped the UI route turned off. Users then needed an override just to reach the UI they protect with Dockflare's own login.

## What Changes

- Dockflare template version 4: the UI route is on and public, with `dockflare.enable: "true"` and `dockflare.access.groups: "public-default-bypass"`. Dockflare's own login protects the UI. To make the route private, the user runs `holo docker access` or sets labels in `compose.local.yml`.
- The route's hostname uses `${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}`, so Compose stops without a domain instead of using `public-domain-unset.invalid`.
- `holo docker new --template dockflare` refuses to create the service while `public_domain` is unset.
- The next steps name the UI's address, `https://<name>.<public_domain>`, after the setup wizard, and drop the `public_domain` step.
- `holo docker access --check` reads an absent `dockflare.enable` as on, and runs the login check only once the local labels are the ones it would write.
- For existing services: `holo update` turns the UI route on and makes it public. The README's migration note says how to keep it off or private.

## Capabilities

### New Capabilities

### Modified Capabilities

- `service-management`: the Dockflare UI route requirement and the next steps after a Dockflare template.
- `cloudflare-access`: the check-only requirement.

## Impact

`crates/holo-docker/src/templates/dockflare.yml`, `scaffold.rs` (version 4 and its hash), `lib.rs` (domain check, next steps), `access.rs` (`route_on`, `check_only`), the e2e tests in `crates/holo/tests/`, and the README.
