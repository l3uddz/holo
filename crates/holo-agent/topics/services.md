# Services

How to add, check, deploy, disable and remove a service.

## Add a service from an image

1. Run `holo docker new <stack>/<name> --image <image>`. Name the stack when
   more than one stack other than `infra` is registered.
2. To add a route at once, add one of `--public 80`, `--private 80` or
   `--direct 80` with the container port, for example
   `holo docker new <stack>/<name> --image <image> --public 80`.
3. Edit the new `<name>/compose.yml`. It is yours to change.
4. Run `holo docker config <stack>` and fix every warning.
5. Deploy with `holo docker up <stack>` only when the user asks.

A name is a short lowercase DNS label: letters, digits and `-`, starting
and ending with a letter or digit. holo refuses a name it cannot use and
says why. It must be unique across all registered stacks. holo never
overwrites a service that exists.

## Add a host-wide service from a template

- `holo docker new dockflare --template dockflare`: the Cloudflare tunnel.
- `holo docker new caddy --template caddy`: direct routes through Caddy.
- `holo docker new autoheal --template autoheal`: restarts unhealthy containers.

holo puts these in the infra stack. A host has one of each. A template takes
no route flag. The file it makes is a managed template file: never edit it.
Follow the next steps that holo prints.

## Conventions in compose.yml

- Run as the host user:
  `user: "${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}"`.
- Set the time zone: `TZ=${HOLO_TIMEZONE}`.
- Keep app data in a bind mount from `${HOLO_DATA_DIR}/<name>`, also for
  helper containers, such as `${HOLO_DATA_DIR}/<name>/db`. Backups cover only
  these folders. holo creates missing bind-mount paths under `data_dir` on
  `holo docker up`.
- Keep the Compose service name equal to the folder name. Give helper
  containers names such as `<name>-db`, unique within the stack.
- Read secrets as `${NAME}` from `holo env`, never as literal values.
- A service that names no `networks` joins its stack's default network
  (`<docker_network>_<stack>`), isolated from other stacks. Keep it so. Run
  `holo agent networks` when services in different stacks must talk.
- `holo docker config` and `holo docker up` warn when a service breaks the
  `user`, `mounts`, `secrets` or `literals` convention. Fix the service. Add
  the label `holo.check.<check>: "false"` only for a real exception, such as
  an image that must start as root, and tell the user why.
- If autoheal runs, give the service a healthcheck that really passes in
  that image, or none at all. A failing check makes autoheal restart it
  over and over.

## Turn a service off or on

- `holo docker disable <service>` writes `.disabled`. The next
  `holo docker up <stack>` stops its containers.
- If `up` then fails with `no service selected`, no service is left in the
  stack and the container keeps running. Run `holo docker down <stack>`
  instead.
- `holo docker enable <service>` removes it.

## Remove a service

1. Ask the user first.
2. Run `holo docker disable <service>`, then `holo docker up <stack>`. If
   `up` fails with `no service selected`, run `holo docker down <stack>`
   instead.
3. Delete the service folder once that command succeeded.
4. App data stays in `${HOLO_DATA_DIR}/<name>`. Delete it only when the user
   asks.

## Check

- `holo docker ls` lists services and their state.
- `holo docker ps` shows managed containers and their status.
- `holo docker logs <service>` shows container logs (add `--compose-service <name>` for a helper service).
- `holo docker restart <service>` restarts a service's container.
- `holo docker exec <service> -- <command>` runs a command inside a running container.
- `holo docker config <stack>` must end with `configuration is valid` and
  show no warning.

For `logs` and `exec`, holo waits for Docker to handle terminal interrupts
and returns Docker's exit code.

Details: https://l3uddz.github.io/holo/services.html
