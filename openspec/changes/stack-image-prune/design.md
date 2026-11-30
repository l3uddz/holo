# Design

## Context

`up` in `crates/holo-docker/src/deploy.rs` ends with `docker image prune -a -f`, run through `Cmd::run`, so a failed prune fails `up` (see proposal.md, Why). `holo docker access` runs the same `up`. It then checks the deployment, and stops the UI and restores `compose.local.yml` on any failure of `up` or of a check.

`up` already reads the resolved configuration once (`docker compose … config --format json`) in its host checks. Compose puts the project name in its top-level `name` field, after `name:` and `COMPOSE_PROJECT_NAME` are applied. `access.rs` already reads that field (`project_name`). Compose labels each container with `com.docker.compose.project`, `com.docker.compose.project.working_dir` and `com.docker.compose.oneoff` (`False` for service containers, `True` for `docker compose run`).

holo runs Compose from the stack root, so the project's working directory is the stack root. `holo stack add` refuses two registered stacks with the same project name, but a stack given with `--dir` is not checked.

The requirements are in `specs/stack-deployment/spec.md`: "The stack's images around up -d", "Which replaced images holo removes" and "How holo removes an image".

## Goals / Non-Goals

**Goals:**

- Remove only images that this stack's own service containers used right before `up -d`, that none of the project's containers use after it, and that nothing else visibly refers to.
- When holo cannot be sure, keep the image.
- Never fail `up` because of the image step.

**Non-Goals:**

- Knowing which images an earlier `up` replaced. holo keeps no state between runs.
- Seeing needs that Docker cannot show, such as a stack that is down, has no containers, and relies on a local image with `pull_policy: never`.

## Decisions

### 1. Note the stack's containers twice

Before `up -d`, holo runs `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=<project>` and then `docker container inspect --format '<format>' <ids>`. The format prints, per container, on one line: the full container ID, the image ID (`.Image`), the `oneoff` label, the image reference (`.Config.Image`), and last the `working_dir` label, which may hold spaces.

- **Before** keeps the service containers (`oneoff` is `False`): their image ID and reference. A one-off container that exits and is removed between the two lists would otherwise look replaced.
- **After** (same two commands, after `up -d`) keeps the image IDs of all containers of the project, one-offs and inactive-profile containers included. They count as use.
- **Ownership.** Each listed container's `working_dir`, made canonical, must be the stack root. If one is not, another directory shares the project name, and `--remove-orphans` may have removed that directory's containers. holo then warns and removes nothing.
- **Validation.** Each line must parse, its container ID must be one that `ps` printed, every printed ID must have exactly one line, and the image ID must start with `sha256:`. Otherwise holo warns and removes nothing. An incomplete second list must never make an image look unused.
- Orphans of this stack (service containers of services that are gone) are in the before list. `--remove-orphans` removes them, so their images are candidates. This is what "the stack replaced" means for a removed service.
- Alternative: `docker compose ps` or `images`. Rejected: whether they include orphans depends on the Compose version, and holo supports Compose from v2.20.3.
- Without the configuration (host checks skipped), holo has no project name and skips the step.
- When the before list is empty (a first deploy), holo skips the after list.

### 2. Choose the images to remove

Candidates are the image IDs noted before and not after. For them, holo runs `docker image inspect --format '{{.Id}} {{json .RepoTags}} {{json .RepoDigests}}' <ids>` and keeps a candidate unless:

- each of its tags equals, after normalizing, the reference of a before container that used it; and
- if it has any tag left, it has a repository digest.

Normalizing turns a reference into Docker's familiar form: it drops `docker.io/library/` and `docker.io/`, drops a `@sha256:…` digest, and adds `:latest` when there is neither tag nor digest. A reference by digest only gives no tag, so its image qualifies only when it has no tag at all.

- The first rule keeps an image that another stack or the operator tagged (`example/app:stable`), and an image with several tags.
- The second rule keeps a locally built image (`app:dev`, no digest), which cannot be pulled again if something still needs it.
- A failed or incomplete `image inspect` keeps every candidate.
- Repository digests themselves are pull records and do not keep an image.

### 3. Guard against image mounts

Docker 28 added mounts of type `image`. In the containerd image store, a removal by ID checks the image a container runs, but not an image mounted into it (Sol's review of this plan, against Moby v28.5.2 `daemon/containerd/image_delete.go`). So, only when there are images to remove, holo runs `docker ps -a -q --no-trunc` and `docker container inspect --format '{{.Id}}{{range .Mounts}} {{.Type}}{{end}}' <ids>` for the whole host. If any mount has type `image`, or the listing fails, holo logs at `info` that it keeps the replaced images, and removes nothing. On a Docker without image mounts the type never appears.

### 4. Remove by ID, without force, without pruning parents

For each chosen ID, holo runs `docker image rm --no-prune <full ID>` through `Cmd::output`, which captures stdout and discards stderr, so Docker's output is never shown.

- `--no-prune` keeps untagged parent images, which a locally built image can have, and which may be shared.
- Without force, Docker refuses an image that any container uses, running or stopped, as a last check.
- One command per image, so one refusal does not keep the others.
- On success: `info` `removed image <short ID>`, the first 12 hex characters after `sha256:`. On failure: `debug` `could not confirm the removal of image <short ID>`, since the image may already be gone.
- Alternative: `docker image prune -a -f --filter label=…`. Rejected: images carry their own labels, not the stack's.

### 5. When the step runs

The first list runs after `pull` and after the DNS phase before start, right before `up -d`. The rest runs last in `up`, where the prune was, after the controller checks and the DNS phase after start. If `up -d` fails, `up` fails as before and the rest does not run.

For `holo docker access`, the step is part of `up`, so it runs before access checks the deployment. Its problems only log, so a refused removal never stops the UI.

### 6. Where the code lives

- New module `crates/holo-docker/src/images.rs`:
  - parsers of the three inspect formats, with validation;
  - the pure choice: candidates, reference normalizing, and the tag and digest rules;
  - the runner that lists, inspects, checks mounts and removes, through `Cmd::output`, and turns every error into the warning or log line of the specs.
- `project_name` moves from `access.rs` to `compose.rs`, shared by `access.rs` and `deploy.rs`.
- `deploy.rs` calls the module from `up` with the project name and the stack root.
- The `Cmd::run` comment that names `image prune` and the `up` help text in `lib.rs` change with it.

Each function stays below cognitive complexity 10 (`mise run lint`).

### 7. Secrets

- The inspect formats print only IDs, labels, mount types, tags and digests, never the environment.
- `.Config.Image` can hold a value interpolated from `.env`. holo uses it only to compare, and never logs it: log lines hold only short image IDs.
- `Cmd::output` never logs a command's output or stderr. Debug logs show the commands, which hold only IDs and the project name.

## Risks / Trade-offs

- [An image with another tag, or a locally built one, is never removed] → holo keeps it on purpose. The README says to run `docker image prune -a` by hand when nothing on the host needs it.
- [A stack that is down, has no containers, and relies on the old image] → Docker cannot show this. With a registry image, that stack pulls it again on its next `up`. The README states the limit.
- [Old images from before this change, or from runs that skipped the step, stay] → The README says how to prune by hand once.
- [Docker's containerd image store] → The containerd store uses different code to delete. The checks before merge run in both stores (see tasks).

## Migration Plan

No migration. Stacks deploy the same way. The README describes the new step and how to prune by hand.
