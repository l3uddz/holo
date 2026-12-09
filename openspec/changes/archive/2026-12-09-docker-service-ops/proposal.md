## Why

Users can deploy, validate, list, and edit services with `holo docker`, but day-to-day operations still drop down to raw `docker` commands with manual container names: checking container status (`docker ps`), reading container logs (`docker logs`), restarting a service (`docker restart`), and opening a shell or running a one-off command (`docker exec`).

## Issue

There is no GitHub issue for this change.

## What Changes

Add four service operation commands to `holo docker`:

- `holo docker ps [<stack>...]`: show managed containers (`holo.managed=true`) for the selected registered stacks, in stack order, with their service address, container name, state, and status.
- `holo docker logs <service> [--compose-service <name>] [-f|--follow] [--tail <n>] [--since <time>] [-t|--timestamps]`: stream logs from the service's managed container directly to the terminal with passthrough exit codes.
- `holo docker restart <service> [--compose-service <name>]`: restart the managed container(s) of a service, with step/done logging and signal handling.
- `holo docker exec <service> [--compose-service <name>] [-u|--user <user>] [-w|--workdir <dir>] [-T|--no-tty] -- <command...>`: run a command inside the service's running container with direct stdio passthrough, automatic TTY detection, and passthrough exit codes.

TUI routing and prefills:
- Route `docker ps` and `docker restart` to the Output pane, with `y` confirmation on `docker restart`.
- Route `docker logs` and `docker exec` to the terminal.
- Prefill `stacks` for `docker ps` and `service` for `docker logs`, `docker restart`, and `docker exec`.

No `holo config` preferences, `HOLO_*` environment variables, or generated Compose files are added or changed.

## Compatibility

Existing stacks deploy the same way. No migration note is needed in `docs/upgrade-notes.md`.

## Non-Goals

- Do not generate `.compose.auto*.yml` or take the per-stack lock for these commands; they query existing managed containers via `docker ps`.
- Do not add `docker stats`, `docker top`, or `docker attach`.
- Do not add `--json` output here (tracked as a separate change).
