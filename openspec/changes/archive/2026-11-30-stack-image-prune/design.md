# Design

## Context

`up` in `crates/holo-docker/src/deploy.rs` ends with `docker image prune -a -f`, run through `Cmd::run`, so a failed prune fails `up` (see proposal.md, Why). `holo docker access` runs the same `up`. It then checks the deployment, and stops the UI and restores `compose.local.yml` on any failure of `up` or of a check.

`up` already reads the resolved configuration once (`docker compose … config --format json`) in its host checks. Compose puts the project name in its top-level `name` field, after `name:` and `COMPOSE_PROJECT_NAME` are applied. `access.rs` already reads that field (`project_name`). Compose labels each container with `com.docker.compose.project`, `com.docker.compose.project.working_dir` and `com.docker.compose.oneoff` (`False` for service containers, `True` for `docker compose run`).

holo runs Compose from the stack root, so the project's working directory is the stack root. `holo stack add` refuses two registered stacks with the same project name, but a stack given with `--dir` is not checked.

The requirements are in `specs/stack-deployment/spec.md`.

## Usage and scope

holo is meant for one user on a dedicated host. A shared host is possible: each user has their own holo config and data folders, and all share one Docker daemon. holo guards against what this host's own stacks do to their images. It does not guard against other machines that drive the same daemon, nor against someone who changes Docker by hand while `holo docker up` runs. The old host-wide prune removed every such image anyway.

A guard that fails closed must not get stuck: a state that is ordinary and lasting must not stop the cleanup on every `up`. So the plan has few guards, and leaves the rest to Docker's own refusal, which protects any image a container uses, whoever owns it.

## Goals / Non-Goals

**Goals:**

- Remove only images that this stack's own service containers used right before `up -d`, and that none of the project's containers use after it.
- The common update, a pull that moves the tag, removes the old image without any lookup.
- Never fail `up` because of the image step.

**Non-Goals:**

- Knowing which images an earlier `up` replaced. holo keeps no state between runs.
- Seeing needs that Docker cannot show: another stack that is down, has no containers, and relies on a local image with `pull_policy: never`; a service in an inactive profile, or a Dockerfile, that names a local image. The old prune removed such images too; another tag keeps an image.
- A service without containers that names an image by another spelling than the stack's containers used (`docker.io/library/redis:7` against `redis:7`). §3 compares references as text.

## Decisions

### 1. Note the stack's containers twice

Before `up -d`, holo runs `docker ps -a -q --no-trunc --filter label=com.docker.compose.project=<project>` and then `docker container inspect --format '<format>' <ids>`. The format prints, per container, on one line: the full container ID, the image ID (`.Image`), the `oneoff` label, the image reference (`.Config.Image`), and last the `working_dir` label, which may hold spaces.

- **Before** keeps the service containers (`oneoff` is `False`): their image ID and reference. A one-off container that exits and is removed between the two lists would otherwise look replaced.
- **After** (same two commands, after `up -d`) keeps the image IDs of all containers of the project, one-offs and inactive-profile containers included. They count as use.
- **Ownership.** For each listed container, holo canonicalizes both its `working_dir` label and the stack root, and they must be equal. A missing label, or a path that does not resolve, fails closed. If any container fails this, another directory shares the project name (a stack given with `--dir`, another user's stack of the same name on a shared host, see #55, or a container left from before the stack moved), and `--remove-orphans` may have removed that directory's containers: holo warns with the short ID of that container, so the operator can remove it, and removes nothing.
- **Validation.** Each line must parse, its container ID must be one that `ps` printed, every printed ID must have exactly one line, and the image ID must be `sha256:` and 64 lowercase hex characters. Otherwise holo warns and removes nothing. An incomplete second list must never make an image look unused.
- **Docker environment.** Every command of this step gets the same environment as `docker compose` (`HOLO_*` and the `holo env` values, on top of holo's own environment, which holds `DOCKER_HOST` when the user sets it). If Compose acted on another daemon, nothing changes on holo's daemon between the two lists, so there are no candidates.
- Orphans of this stack (service containers of services that are gone) are in the before list. `--remove-orphans` removes them, so their images are candidates. This is what "the stack replaced" means for a removed or disabled service.
- Alternative: `docker compose ps` or `images`. Rejected: whether they include orphans depends on the Compose version, and holo supports Compose from v2.20.3.
- Without the configuration (host checks skipped), holo has no project name and skips the step.
- When the before list is empty (a first deploy), holo skips the after list.

### 2. Choose the images to remove

Candidates are the image IDs noted before and not after that are still on the host. holo lists the host's image IDs with `docker image ls -a -q --no-trunc` and skips a candidate that is gone: the containerd image store drops an image at once when a build moves its tag, even while a container still runs from it. If that listing fails or prints a line that is not an image ID, holo warns and removes nothing. For the rest, holo runs `docker image inspect --format '{{.Id}} {{json .RepoTags}}' <ids>`, validated as in §1; if that fails or is incomplete, holo warns and removes nothing. A parse error never quotes the output, which may hold a reference.

- **No tag:** removed, however the stack referred to it. Nothing can name it by a tag. This is the common update: a pull moved the tag to the new image. It needs no lookup.
- **One tag:** removed only when no `.RepoTags` entry holds `@`, a before container of the stack used it by a plain tag, that reference still resolves to the candidate (`docker image inspect --format {{.Id}} <reference>` prints the candidate's ID), and no service names it by that reference (§3).
- **More tags, or a digest reference among its tags:** kept. The operator keeps any image by tagging it once more (`docker tag`); the README says so.

holo classifies each before reference (`.Config.Image`) first. A **plain tag** is `name:tag` or `name` alone (Docker reads it as `name:latest`). A **digest pin** (`name@sha256:…`, `name:tag@sha256:…`) or a **raw ID** (`sha256:…`, or any bare run of lowercase hex characters, which Docker may resolve as an ID prefix) gives no tag: a tag on the image belongs to someone else. holo does not normalize names itself; Docker resolves the reference with its own rules.

- Lookups run only for candidates with one tag. A failed or invalid lookup keeps every candidate: holo removes no image and logs why at `info`. A lookup that succeeds with another ID keeps only that candidate. These lookups name the stack's own references, which `pull` has just fetched, so a lasting failure is not an ordinary state.
- `.RepoDigests` is not read: the containerd store makes one from a local tag, so it proves nothing.
- A locally built image whose only tag is the stack's old one is removed, as the old prune removed it.
- An image pulled by digest: on the classic store its digest is not in `.RepoTags`, so it has no tag and is removed; on the containerd store the digest reference is in `.RepoTags`, so it is kept.
- The lookup logs at `debug` like every command. Its reference argument is masked (`Cmd::secret_arg`), because the reference can hold a value interpolated from `.env`.

### 3. Declared services

A service can need an image while it has no container: `deploy.replicas: 0`, for example. Compose then removes its container, and its image would look replaced. So holo keeps a candidate when a service in the resolved configuration that `up` already read has as its `image` one of the references that the before containers used the candidate by, and that reference still names the candidate:

- an `image` that is an image ID or ID prefix (`sha256:` and hex, or bare hex) keeps the candidate whose ID starts with it, however the containers used it, also one without a tag. Comparing it with the candidate's own ID, not with the containers' references, keeps an image that a scaled-to-zero service names by ID after another service pulled a new tag, and does not keep every rebuild of a built service whose name only looks like hex (`db`);
- a digest reference keeps the candidate that a before container used by that same reference;
- a plain tag keeps a one-tag candidate only after its lookup (§2) shows that it still resolves to the candidate. A plain tag cannot name an image without a tag, so the update by pull still needs no lookup.

holo looks up no service's `image` for this. A lookup of a service's image could fail on every `up` (a missing image with `pull_policy: never` and no replicas) and stop the cleanup for good. Comparing references as text misses another spelling of the same image (see Non-Goals). A service without `image` (built only) gets its name from Compose, which builds it again when it scales up.

### 4. Image mounts

Docker 28 added mounts of type `image`. In the containerd image store, a removal by ID checks the image a container runs, but not an image mounted into it. So, when holo has chosen images to remove, it runs `docker ps -a -q --no-trunc` and `docker container inspect --format '{{.Id}}{{range .Mounts}} {{.Type}}{{end}}' <ids>` for the whole host, validated as in §1. If any mount has type `image`, holo logs at `info` that it keeps the replaced images, and removes nothing. If the listing fails or is incomplete, holo tries it once more, because a short-lived container can exit between `ps` and `inspect`; if that fails too, it warns and removes nothing. This check looks up no image names, so it cannot get stuck on a stale reference. On a Docker without image mounts the type never appears. The listing is a snapshot taken after `up -d`.

### 5. Remove by ID, without force, without pruning parents

For each chosen ID, holo runs `docker image rm --no-prune <full ID>` through `Cmd::output`, which captures stdout and discards stderr, so Docker's output is never shown.

- `--no-prune` keeps untagged parent images, which a locally built image can have, and which may be shared.
- Without force, Docker refuses an image that any container uses, running or stopped, whoever owns it.
- One command per image, so one refusal does not keep the others.
- On success: `info` `removed image <short ID>`, the first 12 hex characters after `sha256:`. On failure: `debug` `could not confirm the removal of image <short ID>`, since the image may already be gone.
- Alternative: `docker image prune -a -f --filter label=…`. Rejected: images carry their own labels, not the stack's.

### 6. When the step runs

The first list runs after `pull` and after the DNS phase before start, right before `up -d`. The rest runs last in `up`, where the prune was, after the controller checks and the DNS phase after start. If `up -d` fails, `up` fails as before and the rest does not run.

For `holo docker access`, the step is part of `up`, so it runs before access checks the deployment. Its problems only log, so a refused removal never stops the UI.

### 7. Where the code lives

- New module `crates/holo-docker/src/images.rs`:
  - parsers of the inspect formats, with validation;
  - the pure choice: candidates, reference classifying, and the tag rules;
  - the runner that lists, inspects, resolves, checks mounts and removes, through `Cmd::output`, and turns every error into the warning or log line of the specs.
- `project_name` moves from `access.rs` to `compose.rs`, shared by `access.rs` and `deploy.rs`.
- `deploy.rs` calls the module from `up` with the project name, the stack root and the resolved configuration.
- The `Cmd::run` comment that names `image prune` and the `up` help text in `lib.rs` change with it.

Each function stays below cognitive complexity 10 (`mise run lint`).

### 8. Secrets

- The inspect formats print only IDs, labels, mount types and tags, never the environment. A parse error of the tag list never quotes the text.
- `.Config.Image` and a service's `image` can hold a value interpolated from `.env`. holo passes the stack's references only to the lookup, as a masked argument, compares services' `image` values only in memory, and logs neither: log lines hold only short image and container IDs.
- `Cmd::output` never logs a command's output or stderr. Debug logs show the commands, which hold only IDs and the project name.

## Risks / Trade-offs

- [An image with another tag, or with a digest reference among its tags, is never removed] → holo keeps it on purpose. The README says to run `docker image prune -a` by hand when nothing on the host needs it.
- [Needs Docker cannot show (see Non-Goals)] → The old prune removed such images too. A registry image is pulled again on that stack's next `up`. The README states the limit, and says to tag an image once more to keep it.
- [An image mount created after the snapshot] → not seen; outside the scope.
- [Old images from before this change, or from runs that skipped the step, stay] → The README says how to prune by hand once.
- [A stack on a shared host with the same directory name as another user's] → the ownership check skips the image step; the container clash itself predates this change and is #55.
- [Docker's containerd image store] → The containerd store uses different code to delete, and drops an image whose tag a build moved at once. The checks before merge ran in both stores (see tasks); §2 skips the dropped images.

## Migration Plan

No migration. Stacks deploy the same way. The README describes the new step and how to prune by hand.
