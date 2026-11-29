# Design

## Context

See proposal.md for the motivation. The current state that shapes the approach:

- `holo docker new` (`crates/holo-docker/src/lib.rs` and `scaffold.rs`) renders one template with `format!`. It checks the name against both groups and against other registered stacks.
- `ingress.rs` plans `compose.auto.ingress.yml` from the resolved configuration. `deploy.rs` creates `tunnel_network` on `up` only when the plan attaches a service to it.
- holo creates missing bind-mount paths under `data_dir` with the permissions of the user who runs holo. It changes no owner.
- Dockflare v3.1.6, read at commit 9c7bed8:
  - In external mode (`USE_EXTERNAL_CLOUDFLARED=true` with `EXTERNAL_TUNNEL_ID`), it starts no cloudflared container and creates no network.
  - Its Docker calls in that mode are reads: ping, version, the container list, container inspect and events. See "Docker calls in external mode" below.
  - It keeps `state.json`, its encrypted configuration and `dockflare.key` under `/app/data`.
  - The image's default user is 65532. Upstream's init container only fixes the owner of a named volume.

## Goals / Non-Goals

**Goals:**

- One command creates a Dockflare stack that deploys with `holo docker up` once two variables and `public_domain` are set.
- The template reuses holo's existing machinery: `holo env`, bind mounts under `data_dir`, the default network, and the tunnel-network attachment. It adds no new generated file and no new preference.

**Non-Goals:**

- A template engine or a template registry. Built-in templates are Rust constants until community templates are planned.
- Health checks of the tunnel beyond "a labelled container is running".

## Decisions

### `--template` on `holo docker new`

A `--template <template>` option takes a clap `ValueEnum` with one value, `dockflare`. clap enforces the option rules:

- `--image` and `--template` form a required argument group that allows one of them. So the usage error for a missing source names both.
- `--template` conflicts with `--public`, `--private` and `--port`.

So the errors come from clap, with exit code 2 like every other usage error, and they list the possible values. The enum lives in `scaffold.rs` beside the templates. `lib.rs` passes either the image or the template to `scaffold::create`, as an enum `Source { Image(&str), Template(Template) }`, so the name checks stay in one place.

Alternatives:

- **A separate subcommand**, such as `holo docker new-dockflare`. It would repeat the name checks and the group argument.
- **A positional template**, as in `holo docker new core dockflare dockflare`. It reads badly.
- **Templates loaded from a directory.** That is the community-templates roadmap item. It needs a trust model, so it is out of scope.

### The template is a file with one placeholder

`crates/holo-docker/src/templates/dockflare.yml` holds the template. `include_str!` compiles it in, and `str::replace` substitutes `__NAME__` with the service name. The name is a checked DNS label, so it contains no `_`, quote, `$` or newline, and the substitution cannot break the YAML. The file still quotes every value, as the default template does.

A `format!` string would need every `{` and `$` doubled in a file of about 100 lines, so it would be hard to review. The existing default template stays as it is.

### A controller label instead of a network in the template

cloudflared needs `tunnel_network`. The template could declare it as an external network itself, but that fails in three ways:

- It breaks when `tunnel_network` equals `docker_network`, because holo then uses the `default` key.
- It clashes with the `holo_tunnel` key in the ingress file.
- `up` would not create the network for a stack whose only tunnel user is cloudflared.

Instead, the template labels cloudflared with `holo.ingress.controller: tunnel`. `ingress.rs` treats that label as "network only". The check runs first in `plan_service`, in a small helper, so the function stays below the complexity limit. A labelled service with any `network_mode` yields no wiring. The existing `networks()` rules then produce the right keys in every network layout, and `uses_tunnel_network()` makes `up` create the network.

The label lives in the `holo.ingress.*` namespace beside `holo.ingress.hostname`. It works for a cloudflared set up by hand, too.

### The controller check after `up`

`prepare_host` returns the plan's facts: whether the tunnel network is used, and whether any route was wired. After `compose up -d`, and only when routes were wired, `deploy.rs` runs this through `Cmd::output`:

```sh
docker ps --filter label=holo.ingress.controller=tunnel --filter status=running --format {{.ID}}
```

- Empty output means a warning that names the label.
- A failed command means a warning with the error.
- `up` still succeeds in both cases.

The check runs after the containers start, so a controller in the same stack counts. It runs before the image prune, because the prune is the slowest step and the warning belongs near the route logs. `status=running` leaves out restarting and exited containers.

The label is only on the cloudflared container. So the check cannot see these failures:

- Dockflare is down, so new routes are not configured;
- cloudflared runs but has a wrong token or tunnel ID;
- the tunnel is unhealthy in Cloudflare.

The README says so.

### Tunnel variables are required with `:?`

`TUNNEL_TOKEN` and `TUNNEL_ID` use `${NAME:?run holo env set NAME}`, as the default template does for `uid`. With `:-`, cloudflared would restart in a loop with no useful message.

Compose interpolates the whole project for every command, so `holo docker config`, `up` and `down` fail for the stack until both variables are stored. The user can also disable the service. The next-steps log and the README say this first.

Variable names: `TUNNEL_TOKEN` and `TUNNEL_ID`. A host runs one tunnel. Distinct names, such as `OTHER_TUNNEL_TOKEN`, are an edit away in the template.

### Networks and users

- `__NAME___internal`, which is `<name>_internal`, is a project network with `internal: true`. Redis and the socket proxy join only it, so neither has a route outside the host.
- Dockflare joins it and `<name>_egress`, an ordinary project network, so it can reach the Cloudflare API. It does not join `default`: every service on `docker_network` could otherwise reach the wizard and the API at `dockflare:5000`. The keys are unique per template name, so two included service files never declare the same network key.
- If the user routes the UI through the tunnel with `holo.ingress: private`, holo adds `holo_tunnel` only, because Dockflare declares its own networks. cloudflared then reaches it on that network.
- cloudflared declares no networks: it sits on `default`, and holo adds `holo_tunnel`.
- Dockflare runs as `${HOLO_UID}:${HOLO_GID}`, so the bind mount needs no init container. Redis, the socket proxy and cloudflared keep their images' own users: the proxy must read the socket as root, and cloudflared's image is already non-root.

### A socket proxy with a path allow-list

Tecnativa's proxy grants whole API sections. `CONTAINERS=1` allows every `GET` under `/containers`, including logs, `archive` (files from any container) and `export`. So a compromised Dockflare could read files from unrelated containers. `wollomatic/socket-proxy` instead allows a method only when its own `-allow<METHOD>` regex matches the path, and refuses everything else. The template runs it with:

- `-listenip=0.0.0.0` and `-allowfrom=<name>`, so only the Dockflare container may connect;
- `-allowGET=(/v1\.[0-9]+)?/(_ping|version|events|containers/json|containers/[a-zA-Z0-9][a-zA-Z0-9_.-]*/json)`;
- `-allowHEAD=(/v1\.[0-9]+)?/_ping`;
- `-watchdoginterval=3600 -stoponwatchdog`, so a broken socket after a Docker upgrade restarts the proxy;
- `read_only: true`, `cap_drop: [ALL]`, `security_opt: [no-new-privileges:true]`, and the socket mounted read-only;
- `user: "0:0"`. The image's default user is `65534:65534`, which cannot open the socket unless the container joins the host's `docker` group by its numeric ID. holo has no preference for that ID. As uid 0, the process owns the socket's access check without any capability, and `cap_drop: [ALL]` with a read-only root leaves it nothing else. The template's comment names `65534:<docker gid>` in `compose.local.yml` as the stricter choice.

**Checked in task 1.1.**
- Dockflare v3.1.6 pins docker-py 7.1.0 (`requirements.txt`). Its `from_env()` uses `version="auto"`, which reads `GET /version` without a version prefix (`_retrieve_server_version` calls `version(api_version=False)`). Every other call is versioned as `/v<api>/...`: `GET /_ping`, `GET /containers/json` (with `all` and `filters` in the query), `GET /containers/<id or name>/json` for `containers.get` and `reload`, and `GET /events`.
- docker-py quotes path arguments with `safe="/:"`, so a container name or a 64-character ID matches `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
- The socket-proxy README (1.14.0, "Setting up the allowlist for requests") says the pattern is matched against the request path, that `^` and `$` are added around it, and that an alternation must be grouped. Both patterns above are anchored as a whole, because their alternations sit inside groups. Query strings are not part of the path, as the README's Traefik example `events.*` shows by needing no query in the pattern.
- `-allowfrom=<name>` takes hostnames as well as networks ("Setting up the IP address or hostname allowlist"). Compose DNS resolves the service name `<name>` on `<name>_internal`.
- Confirmed in the proxy's source at tag 1.14.0 (commit 09e1d85). `cmd/socket-proxy/handlehttprequest.go` matches `r.URL.Path`, so the query is excluded, against patterns compiled as `"^" + regex + "$"` (`internal/config/config.go`). It resolves an `-allowfrom` hostname with `net.LookupIP` on every request, not at startup. So the proxy may start before Dockflare, as `depends_on` makes it, and still admit it.

**Remaining visibility.** Container inspect data includes each container's environment, so Dockflare can read cloudflared's `TUNNEL_TOKEN` and every other container's variables. Dockflare needs inspect for labels, so this is inherent. The README states it.

### Docker calls in external mode (task 1.2)

A full search of v3.1.6 for client calls (`from_env`, `docker_client.*`, `.api.`, `exec_run`, `.logs(`, `.restart(`, `.start(`, `.stop(`, `.remove(`, `.stats(`, archive and attach calls) found:

| Call | Where | In external mode without email |
| --- | --- | --- |
| `from_env`, `ping` | `app/__init__.py`, `tunnel_manager.py` | Runs: `/version`, `/_ping`. |
| `containers.list`, `containers.get`, `reload` | `main.py`, `reconciler.py`, `docker_handler.py` | Runs: list and inspect. |
| `events` | `docker_handler.py` | Runs. |
| `containers.get` of `CLOUDFLARED_CONTAINER_NAME` | `tunnel_manager.get_cloudflared_container` | Returns early when `USE_EXTERNAL_CLOUDFLARED` is set. |
| `networks.get`, `networks.create`, `images.pull`, `containers.run`, `start`, `stop`, `remove` | `tunnel_manager.start_cloudflared_container`, `stop_cloudflared_container` | `main.py`, `initialize_tunnel`, the general-settings route and `/api/v2/agent/*` call them only when external mode is off. The UI's `/start-tunnel` and `/stop-tunnel` buttons have no guard: start returns before any Docker call, because `CLOUDFLARED_NETWORK_NAME` is `None`; stop has no container name. Either way, the proxy would refuse the `POST`. |
| `containers.get("dockflare-mail-manager")`, `restart` | `main.py`, `email_routes.py` | Only when email is enabled. Without the add-on the `get` fails and Dockflare logs it at debug level. |
| `containers.get(<own id>)`, then `container.image` | `routes.py`, the UI's version check | The inspect runs. The image lookup is `GET /images/<id>/json`, which the proxy refuses. Dockflare catches it and logs at debug level, so only the UI's "up to date" hint is lost. |

No network-membership filter depends on `CLOUDFLARED_NETWORK_NAME`. It is `None` in external mode, and its only readers are in `start_cloudflared_container`. `SCAN_ALL_NETWORKS` only sets `all=` on `containers.list`, which includes stopped containers, and filters nothing by network. So every labelled container is found whatever network it is on.

### Image pins

| Service | Image | Reason |
| --- | --- | --- |
| Dockflare | `alplat/dockflare:3.1.6` | The source this design was checked against. |
| Redis | `redis:7.4-alpine` | Upstream uses Redis 7. Run without persistence: `--save ""`, `--appendonly no`. Checked in task 1.3: Dockflare's client is redis-py 4.5.5, and it uses only `get`, `setex`, `delete`, `scan`, `ping`, `publish` and `pubsub`, which every supported Redis has. So no newer major is needed, and 7.4 is the last 7.x line. |
| Socket proxy | `wollomatic/socket-proxy:1.14.0` | Path allow-lists, as above. The current release. |
| cloudflared | `cloudflare/cloudflared:2026.11.2` | The current release. |

`holo docker up` pulls on every deploy, so pinned tags keep a deploy from upgrading Dockflare by surprise. Users bump them in the file.

### Secrets

- **Tunnel token.** It is stored by `holo env` (mode 0600). holo passes it to `docker compose` in the environment, and Compose places it in cloudflared's environment. It is never on a command line. holo never logs it, and never prints `docker compose config` output.
- **Cloudflare API token.** It never passes through holo. The user types it into Dockflare's wizard, and Dockflare stores it encrypted under `/app/data`.
- **Next-steps log.** It names variables and commands only.

A container's environment is visible to anyone who can run `docker inspect` on the host. The README states this, because it is inherent to cloudflared's token mode.

### Compose check (task 4.3)

These checks ran on Docker Compose v5.8.0, in a throwaway stack with a temporary `HOLO_CONFIG` and dummy variable values. They used only `holo docker config`, `docker compose config --format json` read through a filter that printed no environment, and `docker compose --dry-run down`:

- Without the variables, `holo docker config` fails with `required variable TUNNEL_TOKEN is missing a value: run holo env set TUNNEL_TOKEN`. `docker compose --dry-run down` fails with the same hint for both variables, which confirms the `down` part of "Required tunnel variables". A mistyped command in the same session also ran a real `holo docker down` without the variables. It stopped at the same interpolation error before Compose did anything.
- With both stored, `holo docker config` is valid, and the ingress file attaches only `dockflare-cloudflared`, with `default: {}` and `holo_tunnel: {}`.
- In the resolved model:
  - `dockflare` is on `dockflare_egress` and `dockflare_internal` only, and publishes `127.0.0.1:5000`;
  - Redis and the proxy are on `dockflare_internal` only, which is `internal: true`;
  - the proxy runs as `0:0` with a read-only root and keeps the escaped `\.` in its patterns;
  - cloudflared is on `default` (`holo`) and `holo_tunnel`;
  - the quoted long-syntax port (`target: "5000"`) resolves to the number 5000.
- With `tunnel_network` set to `holo`, holo writes no ingress file, and cloudflared stays on `default`, the tunnel network.

## Risks / Trade-offs

- **The extra service names skip the cross-stack checks.** `new` only checks directories, so `<name>-redis` could collide with another stack's Compose service. → Document it in the README. Names with the template name as prefix make a clash unlikely.
- **A hand-built cloudflared without the label.** It makes every routed `up` warn. → A README adoption note gives the one label to add, and says that it also attaches that container to `tunnel_network`.
- **The setup wizard before setup.** Whoever reaches it first configures Dockflare and types the Cloudflare API token into it. → The port is published on `127.0.0.1` only, and Dockflare shares no network with other stacks. The user reaches it through `ssh -L`. A LAN binding belongs in `compose.local.yml`, after setup.
- **Ownership of the data path.** holo creates `${HOLO_DATA_DIR}/<name>` as the user who runs holo, and never changes an owner. After `sudo holo docker up`, or a restore with other owners, Dockflare cannot write its configuration or key, yet Compose validates. → The README makes ownership by `uid`:`gid` a prerequisite, covering existing and restored directories (`chown -R`). The next-steps log names it. Live acceptance checks that the configuration survives a restart.
- **Teardown with a removed variable.** `:?` makes `down` fail before it stops anything, for example during token rotation. → The README's recovery step: store any value again with `holo env set`, then run `down`. Disabling the service is not a recovery, because it drops the containers from the project and leaves them to orphan cleanup.
- **`up` when inspection fails.** `prepare_host` only warns when `docker compose config` fails, so a missing variable reaches network creation before `pull` reports it. → This is existing behaviour, and harmless: the networks are shared and `down` keeps them anyway.
- **Private routes fail open on an unknown Access group.** This is Dockflare's behaviour, recorded in #5. → The README warns. Live acceptance proves that an unauthenticated request to a private route is blocked, and records what an unknown group does.
- **Facts checked from source, not from a running stack.** Tasks 1.1 to 1.3 checked the proxy's paths, the Docker calls and Redis against the source. The review confirmed with Compose v5.8.0 that an included service on `default` plus an `internal: true` network resolves to the parent's external default network, and that `--dry-run down` fails on an unset `:?` variable. Task 4.3 repeats this on the real template. A live tunnel run stays open acceptance for the maintainer.

## Migration Plan

No migration is required. A host that already runs a hand-built cloudflared adds `holo.ingress.controller: tunnel` to that service to silence the new warning. Rollback is a revert: the label then does nothing.
