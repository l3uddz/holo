# Proposal

## Why

autoheal (#37) restarts only containers that have a healthcheck and report `unhealthy`. Of the services in holo's built-in templates, only `autoheal` has one. The v0.7.0 server check showed the result: on a stack with Dockflare and autoheal, autoheal protects nothing but itself, and a hung Dockflare, Redis or cloudflared stays hung (#70).

## What Changes

Each service gets a healthcheck that runs in its own image, with no new tool, mount, published port or secret:

| Service | Check |
| --- | --- |
| `<name>` of `dockflare` | `wget` of Dockflare's `/ping` on `127.0.0.1:5000`, which needs no login |
| `<name>-redis` | `redis-cli ping` answers `PONG` |
| `<name>-cloudflared` | `cloudflared tunnel --metrics 127.0.0.1:20241 ready`: at least one connection to Cloudflare's edge |
| each `<name>-socket-proxy` (`dockflare`, `caddy`, `autoheal`) | the proxy's own `/healthcheck` binary: the proxy can open the Docker socket |

- **Timing.** Every check runs every 30 seconds, with a 10-second timeout. A service is `unhealthy` after 3 failures in a row. Failures in the first 60 seconds after a start don't count. So autoheal acts after about 90 seconds of failure, and never during a slow start.
- **cloudflared** gets `--metrics 127.0.0.1:20241`, so its metrics and readiness endpoint listen only inside its container, on a known port.
- **Each socket proxy** gets `-allowhealthcheck`. The proxy then also listens on `127.0.0.1:55555` inside its container, for its health check binary only. Its allow-list does not change.
- **Caddy gets no healthcheck.** Its image holds only the `caddy` binary, and its admin API is off, so nothing in the image can ask Caddy whether it serves. Docker still restarts Caddy when it exits.
- **Template versions.** `dockflare` goes to version 5, `caddy` to 3, and `autoheal` to 2, so `holo update` rewrites existing services. The next `holo docker up` then recreates the changed containers.

Non-goals:

- Healthchecks for services made with `--image`.
- Changing an image to get a healthcheck.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: new requirements for the healthchecks of the template services, the socket proxies' health endpoint, cloudflared's metrics address, and Caddy without a healthcheck.

## Impact

- **Code:** `crates/holo-docker/src/templates/{dockflare,caddy,autoheal}.yml`, and the versions and hashes in `scaffold.rs`.
- **Tests:** the template tests in `scaffold.rs`, and the version checks in `crates/holo/tests/cli.rs`.
- **Docs:** README: the healthchecks, and the update note of each template.
- **Issue:** delivers #70.
