# Design

## Context

`up` in `crates/holo-docker/src/deploy.rs` ends with `docker image prune -a -f`, run through `Cmd::run`, so a failed prune fails `up` (see proposal.md, Why). `holo docker access` runs the same `up`, and stops the UI on any failure of it.

`up` already reads the resolved configuration once (`docker compose … config --format json`) in its host checks. Compose puts the project name in its top-level `name` field. `access.rs` already reads that field (`project_name`), and finds a service's containers by the label `com.docker.compose.project=<project>`.

## Goals / Non-Goals

**Goals:**

- Remove only images that this stack's containers used right before `up -d` and no longer use after it.
- Let Docker's own refusal protect images in use, so holo needs no knowledge of other stacks.
- Never fail `up` because of the image step.

**Non-Goals:**

- Knowing which images an earlier `up` replaced. holo keeps no state between runs.
- Removing images by tag or by name.

## Decisions

### Find the stack's containers by the Compose project label

holo lists `docker ps -a -q --filter label=com.docker.compose.project=<project>`, with the project name from the `name` field of the configuration that the host checks read.

- `-a` includes stopped containers and orphans, so the images of services that `--remove-orphans` removes are noted too.
- Alternative: `docker compose ps -a -q` or `docker compose images -q`. Rejected: whether they include orphans depends on the Compose version, and holo supports Compose from v2.20.3.
- Without the configuration (host checks skipped), holo has no project name and skips the image step. Guessing the name from the directory would be wrong for a stack that sets `name:` or `COMPOSE_PROJECT_NAME`.

### Note the image ID and the configured name

For the listed IDs, holo runs `docker container inspect --format '{{.Image}} {{.Config.Image}}' <id>…`. `.Image` is the image ID the container runs. `.Config.Image` is the name from the Compose file, used only for the log line. The format prints only these two fields, never the environment or other fields that can hold secrets.

### Remove by ID, without force, one at a time

For each ID noted before and missing after, holo runs `docker image rm <id>` through `Cmd::output`, which discards Docker's stderr and does not print stdout.

- Without force, Docker refuses an image that any container on the host uses, running or stopped, and an ID that has tags in several repositories. Both are kept, which is the safe side.
- One command per image, so one refusal does not keep the others.
- On success, holo logs `removed image <name> (<short ID>)` at `info`, where the short ID is the first 12 hex characters. On failure, it logs at `debug` that it kept the image.
- Alternative: `docker image prune -a -f --filter label=…`. Rejected: images carry their own labels, not the stack's, so no filter selects "replaced by this stack".

### When the step runs

The first list runs after `pull` and after the DNS phase before start, right before `up -d`. The second list and the removals run last, where the prune was, after the controller checks and the DNS phase after start. When the first list finds no container (a first deploy), holo skips the second list.

A failure to list or inspect logs a warning (`not removing replaced images: <cause>`) and skips the removals. `up` still logs `stack is up`.

### Where the code lives

- New module `crates/holo-docker/src/images.rs`:
  - a pure function that, from the before and after maps of image ID to name, returns the images to remove;
  - the parser of the `docker container inspect` lines;
  - the runner that lists, inspects and removes through `Cmd`.
- `project_name` moves from `access.rs` to `compose.rs`, so that `access.rs` and `deploy.rs` share it.
- `deploy.rs` calls the module from `up`. `Prepared` already carries the configuration.

Each function stays below cognitive complexity 10. Errors carry context with `anyhow` and the step only turns them into warnings.

### Secrets

No secret goes into these commands. The `inspect` format prints only image fields. `Cmd::output` never logs a command's output, and holo's own log lines hold only the image name and the short ID.

## Risks / Trade-offs

- [An image with tags in several repositories is never removed] → Docker needs force for it. holo keeps it and logs at `debug`. The operator can prune by hand.
- [An image that another stack uses, while that stack's containers are removed, can be removed] → The same image ID would have been removed by the old prune too. The other stack pulls it again on its next `up`.
- [Old images from before this change, or from runs where the step was skipped, stay] → They are no longer the stack's images, so holo does not know them. The README says to run `docker image prune -a` by hand once, when nothing on the host needs those images.
- [A container that another process creates for the project between the two lists] → Its image is in the after list, so it is kept.
- [Docker's containerd image store, where image IDs are manifest digests] → `.Image` and `docker image rm` use the same ID in both stores. The live check on the test server confirms it.

## Migration Plan

No migration. Stacks deploy the same way. The README's command table and the text about `up` describe the new step, and say how to prune by hand.
