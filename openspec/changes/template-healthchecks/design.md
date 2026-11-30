# Design

## Context

- **Dockflare 3.1.6** (`alplat/dockflare`, `dockflare/Dockerfile` at tag `v3.1.6`):
  - its `python:3.13-slim` image installs `wget`;
  - it listens on port 5000 inside the container;
  - `GET /ping` (`web.ping` in `app/web/routes.py`) answers `{"status":"ok",…}`. Its auth and setup check lists `web.ping` among the endpoints that need no login.
- **Redis** `redis:7.4-alpine` has `sh`, `grep` and `redis-cli`.
- **cloudflared 2026.11.2** (`cmd/cloudflared/tunnel/subcommands.go`, `buildReadyCommand`):
  - `cloudflared tunnel --metrics <addr> ready` calls `http://<addr>/ready` and exits non-zero unless it answers 200;
  - `/ready` (`metrics/readiness.go`) answers 200 while at least one connection to the edge is up;
  - `--metrics` must be given to both the running tunnel and `ready`.
- **wollomatic/socket-proxy 1.14.0:**
  - the image (`FROM scratch`) holds `/socket-proxy` and `/healthcheck`;
  - with `-allowhealthcheck`, `healthCheckServer` (`cmd/socket-proxy/checksocketconnection.go`) listens on `127.0.0.1:55555` and answers `HEAD /health` with 200 when it can open the Docker socket, else 503;
  - `/healthcheck` (`cmd/healthcheck/main.go`) sends that request and exits non-zero unless it gets 200.
- **caddy-docker-proxy 2.13.1:** the image (`FROM scratch`) holds `/bin/caddy` and CA certificates only. The template sets `CADDY_ADMIN: "off"`, so `caddy` has no API to ask, and Caddy listens on 80 and 443 only for configured sites.

## Decisions

### 1. The checks

- **Dockflare:**
  ```yaml
  healthcheck:
    test: ["CMD", "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:5000/ping"]
  ```
  `wget` follows redirects, so a setup redirect still counts as up. It needs no login, and sends no secret.
- **Redis:**
  ```yaml
  test: ["CMD-SHELL", "redis-cli ping | grep -q PONG"]
  ```
  This also catches an error reply such as `LOADING`, for which `redis-cli` may still exit 0.
- **cloudflared:**
  ```yaml
  command: ["tunnel", "--no-autoupdate", "--metrics", "127.0.0.1:20241", "run"]
  test: ["CMD", "cloudflared", "tunnel", "--metrics", "127.0.0.1:20241", "ready"]
  ```
  `127.0.0.1` keeps the metrics inside the container. `20241` is cloudflared's own first default port.
- **Socket proxies:**
  ```yaml
  command: [..., "-allowhealthcheck"]
  test: ["CMD", "/healthcheck"]
  ```
- **Timing** for all of them: `interval: 30s`, `timeout: 10s`, `retries: 3`, `start_period: 60s`. autoheal acts on `unhealthy` only, which needs 3 failures in a row, after the start period. A slow start, or one failed check, never triggers a restart.

### 2. Caddy

No healthcheck. A check needs a program in the image that talks to Caddy, and only `caddy` itself is there. Its admin API is off on purpose, as the template explains. A request to port 80 fails while no site is configured, so it would make autoheal restart a healthy Caddy over and over. The README says so. Docker's `restart: unless-stopped` still covers an exit.

### 3. Versions

- **New versions:** `dockflare` 4 → 5, `caddy` 2 → 3, `autoheal` 1 → 2, each with its new hash in `template_versions_match_their_text`.
- **Images:** unchanged, so the rechecks that AGENTS.md asks for on an image change don't apply.
- **Existing services keep working:**
  - their data, names and networks stay;
  - a `compose.local.yml` that replaces `command` of cloudflared or a proxy replaces the whole list, as before. That service then has no metrics address or health endpoint, and its check fails. The README tells the user to keep those flags in such an override.

### 4. Tests

- **`scaffold.rs`:** the healthcheck lines of each service, the new flags, and the new versions and hashes. Caddy has no `healthcheck:` key.
- **A read-only `docker compose config`** of each rendered template, in a throwaway directory, to check that Compose accepts the `healthcheck` keys.
- **The server check**, with the maintainer's go-ahead:
  - `holo update` rewrites `dockflare` and `autoheal`;
  - one `holo docker up --stack holo`;
  - every container becomes `healthy` within a few minutes;
  - autoheal restarts none of them.

## Risks / Trade-offs

- [A check that is wrong makes autoheal restart a healthy service every 90 seconds] → Every check is read from the image's source. The server check confirms `healthy` before anyone relies on it.
- [A long outage of Cloudflare's edge makes cloudflared `unhealthy`, and autoheal restarts it] → A restart reconnects too, and cloudflared keeps no state. This is what autoheal is for.
- [A user override of `command` drops the new flags] → The README says so.
