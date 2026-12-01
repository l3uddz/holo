# Autoheal

### Autoheal: `holo docker new --template autoheal`

Docker restarts a container when it exits, but not when its healthcheck
says `unhealthy`. [autoheal](https://github.com/willfarrell/docker-autoheal)
does that, for containers that carry its label.

```sh
holo docker new autoheal --template autoheal
holo config set autoheal_label autoheal
holo docker up
```

- **The label.** While `autoheal_label` is set, holo gives every service of
  every stack the label `<autoheal_label>: "true"` when it deploys. Setting,
  unsetting or renaming the preference changes every service, so the next
  `holo docker up` of each stack recreates its containers. The autoheal
  service needs the preference, so disable it with `holo docker disable
  autoheal` before you unset it.
- **Opting out.** A service that sets the label itself keeps its own value:
  `holo docker override web --label autoheal=false`. For a helper service of
  a template, name it:
  `holo docker override dockflare --compose-service dockflare-redis --label autoheal=false`.
- **Only containers with a healthcheck** are ever restarted. holo does not
  check which services have one. The built-in templates have them; see
  below. For your own services, add a `healthcheck` to their `compose.yml`.
- **The template** runs autoheal as `65534:65534`, read-only and without
  capabilities. It reaches Docker only through a socket proxy that allows
  two calls: the container list and a restart. So it can restart any
  container on the host, but read or change nothing else. Both sit on an
  internal network with no way out, so webhook notifications need a network
  of your own in `compose.local.yml`.
- autoheal publishes no versioned image, so the template pins `latest` by
  its digest, and a template update moves it. Version 2 of the template
  gives the socket proxy a healthcheck.

#### Healthchecks of the templates

Each check runs every 30 seconds and may take 10. Three failures in a row
make a container `unhealthy`, and failures in the first 60 seconds after a
start don't count.

| Service | Healthy when |
| --- | --- |
| Dockflare | it answers `/ping` on its port 5000 |
| `<name>-redis` | `redis-cli ping` gets `PONG` |
| `<name>-cloudflared` | the tunnel has a connection to Cloudflare (`cloudflared tunnel ready`, against its metrics on `127.0.0.1:20241` inside the container) |
| each `<name>-socket-proxy` | the proxy can open the Docker socket (its own `/healthcheck`, against `127.0.0.1:55555` inside the container) |
| Caddy | no check: its image holds only `caddy`, and its admin API is off, so nothing can ask it |

The extra addresses listen inside their own container only. The proxies'
allow-lists don't change.
