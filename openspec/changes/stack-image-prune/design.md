# Design

## Context

`up` in `crates/holo-docker/src/deploy.rs` ends with `docker image prune -a -f`, run through `Cmd::run`, so a failed prune fails `up` (see proposal.md, Why). `holo docker access` runs the same `up`. It then checks the deployment, and stops the UI and restores `compose.local.yml` on any failure of `up` or of a check.

`up` already reads the resolved configuration once (`docker compose … config --format json`) in its host checks. Compose puts the project name in its top-level `name` field, after `name:` and `COMPOSE_PROJECT_NAME` are applied. `access.rs` already reads that field (`project_name`). Compose labels each container with `com.docker.compose.project`, `com.docker.compose.project.working_dir` and `com.docker.compose.oneoff` (`False` for service containers, `True` for `docker compose run`).

holo runs Compose from the stack root, so the project's working directory is the stack root. `holo stack add` refuses two registered stacks with the same project name, but a stack given with `--dir` is not checked.

The requirements are in `specs/stack-deployment/spec.md`: "The stack's images around up -d", "Which replaced images holo removes" and "How holo removes an image".

## Assumptions

The rules below hold under these assumptions, which the README states:

- One operator deploys the host's stacks with holo. No other client, such as Compose over SSH to the same socket, drives a project of the same name on the same daemon.
- Nobody switches the Docker context, or tags an image that the step is about to remove, while `holo docker up` runs.

Within them, holo checks what it can cheaply check (§1–§4). Outside them, the step can remove an image that it should keep; the old host-wide prune removed all such images anyway.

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
- **Ownership.** For each listed container, holo canonicalizes both its `working_dir` label and the stack root, and they must be equal. A missing label, or a path that does not resolve, fails closed. If any container fails this, another directory may share the project name, and `--remove-orphans` may have removed that directory's containers: holo warns and removes nothing. Limit: the label records the path Compose saw when it made the container. If that path was a symlink that now points elsewhere, the comparison uses today's target.
- **Validation.** Each line must parse, its container ID must be one that `ps` printed, every printed ID must have exactly one line, and the image ID must be `sha256:` and 64 lowercase hex characters. Otherwise holo warns and removes nothing. An incomplete second list must never make an image look unused.
- **Docker environment.** Every command of this step gets the same environment as `docker compose` (`HOLO_*` and the `holo env` values, such as `DOCKER_HOST`).
- **Local daemon only.** Compose also reads `DOCKER_HOST` and `DOCKER_CONTEXT` from the stack's `.env`, in syntaxes that holo's `.env` reader skips (such as `DOCKER_HOST: tcp://…`), and from files named in `COMPOSE_ENV_FILES`. holo's own `docker` commands see none of these. And with a remote daemon, another client may run a checkout at the same path with the same project name. So, right before the first list, holo runs `docker context inspect --format {{.Endpoints.docker.Host}}` with the Compose environment, and goes on only when it prints a `unix://` endpoint and none of `DOCKER_HOST`, `DOCKER_CONTEXT` and `COMPOSE_ENV_FILES` appears in the raw text of the stack's `.env` or in that environment. A plain text search needs no parser, so no syntax slips past it. Otherwise it logs at `info` that it keeps the replaced images. On one host, two checkouts cannot share a path, so the label check is sound under the assumptions.
- **Pinned endpoint.** Every later command of the step runs with `DOCKER_HOST` set to the endpoint that passed, so a context switch during `up` cannot move the removals to another daemon.
- Orphans of this stack (service containers of services that are gone) are in the before list. `--remove-orphans` removes them, so their images are candidates. This is what "the stack replaced" means for a removed service.
- Alternative: `docker compose ps` or `images`. Rejected: whether they include orphans depends on the Compose version, and holo supports Compose from v2.20.3.
- Without the configuration (host checks skipped), holo has no project name and skips the step.
- When the before list is empty (a first deploy), holo skips the after list.

### 2. Choose the images to remove

Candidates are the image IDs noted before and not after. For them, holo runs `docker image inspect --format '{{.Id}} {{json .RepoTags}}' <ids>`, validated as in §1. It keeps a candidate unless:

- it has no tag; or
- it has exactly one tag, no `.RepoTags` entry holds `@`, a before container of the stack used it by a plain tag, and that reference still resolves to the candidate: `docker image inspect --format {{.Id}} <reference>` prints the candidate's ID.

holo classifies each before reference (`.Config.Image`) first. A **plain tag** is `name:tag` or `name` alone (Docker reads it as `name:latest`). A **digest pin** (`name@sha256:…`, `name:tag@sha256:…`) or a **raw ID** (`sha256:…`, or 12 to 64 lowercase hex characters, which Docker may resolve as an ID prefix) gives no tag: the stack used the digest, so a tag on the image belongs to someone else. holo does not normalize names itself. Docker resolves the reference with its own rules, so `docker.io/example/app:1` and `example/app:1` both work, and a different name that Docker prints alike (`docker.io/localhost/app:1` as `localhost/app:1`) does not resolve to the candidate and keeps it.

- Another tag keeps the image, so the operator keeps any image by tagging it once more (`docker tag`). The README says so.
- A `.RepoTags` entry with `@` is a digest reference, which the containerd store lists there; it keeps the image.
- Repository digests (`.RepoDigests`) are not read: they do not prove where an image came from, because the containerd store makes one from a local tag.
- A locally built image whose only tag is the stack's old one is removed, as the old prune removed it. No metadata in both stores tells a local build from a pulled image. A stack that is down, has no containers, and needs that image is invisible to Docker; that limit is documented (see Risks).
- An image pulled by digest: on the classic store its digest is not in `.RepoTags`, so it has no tag and is removed; on the containerd store the digest reference is in `.RepoTags`, so it is kept.
- A failed or incomplete `image inspect` keeps every candidate. A failed resolution keeps that candidate.
- The resolution command logs at `debug` like every command. Its reference argument is masked (`Cmd::secret_arg`), because the reference can hold a value interpolated from `.env`.
- **Recheck.** Right before each removal, holo runs `docker image inspect --format '{{.Id}} {{json .RepoTags}}' <id>` again, and removes only when the candidate still qualifies with the same tags. This narrows, but cannot close, the window in which someone tags the image; see Assumptions.

### 3. Guard against image mounts

Docker 28 added mounts of type `image`. In the containerd image store, a removal by ID checks the image a container runs, but not an image mounted into it (Sol's review of this plan, against Moby v28.5.2 `daemon/containerd/image_delete.go`). So, only when there are images to remove, holo runs `docker ps -a -q --no-trunc` and `docker container inspect --format '{{.Id}}{{range .Mounts}} {{.Type}}{{end}}' <ids>` for the whole host, validated as in §1: one line for each listed container, and no other. If any mount has type `image`, or the listing fails or is incomplete, holo logs at `info` that it keeps the replaced images, and removes nothing. On a Docker without image mounts the type never appears.

Limit: the check is a snapshot, taken after `up -d` and before the removals. A container that gets an image mount after the snapshot is not seen, and the containerd store does not check mounts when it deletes by ID. Making this airtight would need a lock in Docker. The specs promise only that holo removes nothing when the snapshot shows an image mount.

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
  - the pure choice: candidates, reference classifying, and the tag rules;
  - the runner that lists, inspects, checks mounts and removes, through `Cmd::output`, and turns every error into the warning or log line of the specs.
- `project_name` moves from `access.rs` to `compose.rs`, shared by `access.rs` and `deploy.rs`.
- `deploy.rs` calls the module from `up` with the project name and the stack root.
- The `Cmd::run` comment that names `image prune` and the `up` help text in `lib.rs` change with it.

Each function stays below cognitive complexity 10 (`mise run lint`).

### 7. Secrets

- The inspect formats print only IDs, labels, mount types, tags and digests, never the environment.
- `.Config.Image` can hold a value interpolated from `.env`. holo passes it only to the resolution command, as a masked argument, and never logs it: log lines hold only short image IDs.
- `Cmd::output` never logs a command's output or stderr. Debug logs show the commands, which hold only IDs and the project name.

## Risks / Trade-offs

- [An image with another tag, or with a digest reference among its tags (the containerd store's record of a digest pin), is never removed] → holo keeps it on purpose. The README says to run `docker image prune -a` by hand when nothing on the host needs it.
- [A stack that is down, has no containers, and relies on the old image, such as a local build with `pull_policy: never`] → Docker cannot show this, and the old prune removed such images too. A registry image is pulled again on that stack's next `up`. The README states the limit, and says to tag an image once more to keep it.
- [An image mount created during the removal] → see §3.
- [Old images from before this change, or from runs that skipped the step, stay] → The README says how to prune by hand once.
- [A remote daemon, or a daemon chosen in the stack's `.env`] → holo keeps every image there (§1). The operator prunes by hand.
- [Docker's containerd image store] → The containerd store uses different code to delete. The checks before merge run in both stores (see tasks).

## Migration Plan

No migration. Stacks deploy the same way. The README describes the new step and how to prune by hand.
