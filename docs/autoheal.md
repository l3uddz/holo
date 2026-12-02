# Autoheal

This page helps you restart containers whose healthcheck fails, with the
autoheal template. For other terms, see
[Words holo uses](README.md#words-holo-uses).

A healthcheck is a command that Docker runs in a container at fixed times.
When it fails a set number of times in a row, Docker marks the container
`unhealthy`. Docker restarts a container when it exits, but not when it is
`unhealthy`. [autoheal](https://github.com/willfarrell/docker-autoheal)
restarts it, for containers that carry its label.

## Set up autoheal

```sh
holo docker new autoheal --template autoheal
holo config set autoheal_label autoheal
holo docker up
```

holo puts the service in the [infra stack](stacks.md#the-infra-stack).
`holo docker up` without a stack name deploys every stack, so that every
service gets the label.

## The label

While `autoheal_label` is set, holo gives every service of every stack the
label `<autoheal_label>: "true"` when it deploys.

Changing `autoheal_label` (setting, unsetting, or renaming it) changes
every service. The next `holo docker up` of each stack recreates its
containers.

The autoheal service needs `autoheal_label`. Before you unset it, disable
the service:

```sh
holo docker disable autoheal
holo config unset autoheal_label
```

## Leave a service out

A service that sets the label itself keeps its own value:

```sh
holo docker override web --label autoheal=false
```

For a helper service of a template, name it with `--compose-service`:

```sh
holo docker override dockflare --compose-service dockflare-redis --label autoheal=false
```

## Only containers with a healthcheck

autoheal restarts only containers that have a healthcheck. holo does not
look at which services have one. The built-in templates have them. See
[Healthchecks of the templates](#healthchecks-of-the-templates). For your
own services, add a `healthcheck` to their `compose.yml`.

## What the template runs

- autoheal runs as `65534:65534`, read-only and without capabilities.
- autoheal reaches Docker only through a socket proxy that allows two calls:
  the container list and a restart. It can restart any container on the
  host, but it can read or change nothing else.
- Both containers are on an internal network with no way out. Webhook
  notifications need a network of your own in `compose.local.yml`.
- autoheal publishes no versioned image. The template pins `latest` by its
  digest (image hash), and updating the template moves that digest.

## Healthchecks of the templates

Each check runs every 30 seconds and can take 10 seconds. Five failures in
a row, about 2.5 minutes, make a container `unhealthy`. cloudflared gets ten,
about 5 minutes, because it reconnects to Cloudflare on its own after a short
network outage. Failures in the first 60 seconds after a start do not count.

| Service | Healthy when |
| --- | --- |
| Dockflare | it answers `/ping` on its port 5000 |
| `<name>-redis` | `redis-cli ping` gets `PONG` |
| `<name>-cloudflared` | the tunnel has a connection to Cloudflare (`cloudflared tunnel ready`, against its metrics on `127.0.0.1:20241` inside the container) |
| each `<name>-socket-proxy` | the proxy can open the Docker socket (its own `/healthcheck`, against `127.0.0.1:55555` inside the container) |
| Caddy | no check: its image holds only `caddy`, and its admin API is off, so nothing can ask it |

The extra addresses listen inside their own container only. The allow-lists
of the proxies do not change.

## If something goes wrong

- If a container is `unhealthy` but autoheal does not restart it, make sure
  that the container has the label. Run
  `docker inspect --format '{{json .Config.Labels}}' <container>`. Look for
  `<autoheal_label>` in the output. If it is missing, run `holo docker up`
  for its stack.
- If a container restarts again and again, its healthcheck fails while the
  service works. Leave the service out (see
  [Leave a service out](#leave-a-service-out)). Then fix its healthcheck.
- If Compose stops with `run holo config set autoheal_label autoheal`, the
  autoheal service needs the preference. Set it, or disable the service.
- If Compose stops with `run holo config set docker_gid <gid>`, holo did
  not detect the group of the Docker socket. See
  [Configuration](configuration.md#the-gid-of-the-docker-socket).
