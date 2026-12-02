## Why

Every healthcheck of the built-in templates marks its service `unhealthy` after 3 failures 30 seconds apart, which is about 90 seconds. autoheal then restarts the container at once. The check of `<name>-cloudflared` fails while the tunnel has no connection to Cloudflare. On one host, the QUIC path to the edge dropped for 1 to 2 minutes several times in an hour. cloudflared reconnected on its own each time, but autoheal once restarted it in the middle of a reconnect. This change delivers GitHub issue #324.

## What Changes

- `<name>-cloudflared` allows 10 failed checks in a row, about 5 minutes, before Docker marks it `unhealthy`.
- Every other template healthcheck (Dockflare, its redis, and the socket proxies of the Dockflare, Caddy and autoheal templates) allows 5, about 2.5 minutes.
- The templates go to new versions: Dockflare 9, Caddy 6 and autoheal 5. `holo update` rewrites the managed files, and the next `holo docker up infra` recreates the containers whose healthcheck changed.

## Capabilities

### Modified Capabilities

- `service-management`: the healthcheck timing of the built-in templates.

## Non-goals

- A `holo config` preference for the timing. A service can still change its healthcheck in `compose.local.yml`.
- Changes to autoheal's own settings, or to cloudflared's protocol.

## Impact

No command, option or preference changes. Existing stacks deploy the same way. After `holo update`, one `holo docker up infra` recreates the template containers once.
