# Tasks

## 1. Share the project name — `refactor(docker): share the compose project name`

- [x] 1.1 Move `project_name` from `access.rs` to `compose.rs`, with its unit test, and use it from `access.rs`. Verify: `cargo test -p holo-docker` and the `access.rs` end-to-end tests pass unchanged.

## 2. Remove only the images the stack replaced — `fix(docker): remove only the images a stack replaced on up`

- [x] 2.1 Add `crates/holo-docker/src/images.rs` with the parsers and the pure choice (design 1–4). Verify with unit tests:
  - parsing: a valid line; a `working_dir` with spaces; a missing, extra or duplicate line, an unknown container ID, and an image ID that is not `sha256:` and 64 lowercase hex characters, which all make the listing invalid;
  - ownership: a container of another directory, one without the label, and one whose path does not resolve make the listing unusable; a symlinked stack root matches its target;
  - candidates: an updated image is a candidate, an image still used after is not, a one-off before is ignored, a one-off after counts as use, an empty before list gives none;
  - classifying: `nginx`, `nginx:1`, `docker.io/example/app:1`, `localhost:5000/app` (a port is not a tag) are plain tags; `example/app:1@sha256:…` and `example/app@sha256:…` are digest pins; `sha256:…` and a bare hex reference of any length (`0123`, `01234567`, 64 characters) give no tag;
  - choice: no tag (removed, no lookup needed, also when the stack used it by ID); one tag and the stack's plain reference resolves to it (removed); it resolves to another ID (only that one kept); a failed lookup (nothing removed, also with a second, eligible candidate; end to end, as is a lookup that prints no image ID); another tag (kept); two tags (kept); a digest pin with a tag left (kept); a digest reference in the tags (kept); a service's `image` equal to the reference of a one-tag candidate whose tag still resolves to it (kept), an ID or ID prefix of the candidate, or a digest reference the stack used it by (kept), while a plain tag, another image's ID or a hex-looking name keeps no untagged candidate;
  - the mount check: an `image` mount keeps all; an invalid host listing keeps all;
  - the short ID of 12 hex characters.
- [x] 2.2 Add the runner in `images.rs` (design 1–5) and call it from `up` in `deploy.rs` (design 6): list before `up -d`, the rest at the end; lookups only for one-tag candidates, with masked references; skip with a warning without a configuration, on another directory, or on an invalid listing; `info` when an image mount or a failed lookup keeps the images; `docker image rm --no-prune <id>` one by one through `Cmd::output`. `down` stays as it is. Update the `Cmd::run` comment and the `up` help text in `lib.rs`. Verify: `mise run lint` passes with the complexity limit.
- [x] 2.3 Update the fake `docker` scripts and expected command lists in `crates/holo/tests/cli.rs` and `access.rs` (the fake in `dns.rs` already prints a project `name` and answers every `ps`): the fakes print a project `name` in the resolved configuration and log every call; the `cli.rs` fakes list no project containers, so the image step stops there, and the `access.rs` fake answers `ps`, `container inspect`, `image ls`, `image inspect` and `image rm` from per-test files; `pull` prints `Pulled`, which the deploy-sequence test expects on stderr. Verify: all existing end-to-end tests pass.
- [x] 2.4 Add end-to-end tests in `crates/holo/tests/images.rs`, with their own fake `docker`, for the scenarios of "Host checks are optional on up" (Configuration cannot be read: no `docker image rm`), "The stack's images around up -d" (Containers listed, Same environment as Compose, Project of another directory, One-off container, Incomplete listing, First deploy, Failed start), "Which replaced images holo removes" (Old image already gone, Image listing fails, Update by pull, New tag in the Compose file, The old tag names another image, Old tag cannot be resolved, Image used by its ID, Untagged image used by its ID, Another tag on the old image, Image pinned by digest, Images outside the stack, Down removes no image), "Declared services keep their images" (Service scaled to zero, and scaled back up in the same test, where the fake refuses to start a removed image; Service scaled to zero that names its image by ID; Pulled image that another service names by ID; Service image missing from the host), "Image mounts keep every image" (Image mount on the host, Host listing fails, Host listing fails once), "How holo removes an image" (Removed, Docker refuses the removal), "Docker output stays off stdout" (Removal output), plus:
  - the project filter uses the `name` of the resolved configuration (a stack whose `compose.yml` sets `name: edge`, and one whose `.env` sets `COMPOSE_PROJECT_NAME`, both as the fake's resolved `name`);
  - `holo docker up --all` with two stacks that used the same old image: the first stack's `image rm` is refused while the second stack's container still uses it, and the second stack removes it after replacing its container;
  - an `image rm` of an image that is already gone only logs at `debug`;
  - a malformed after-list keeps every image;
  - `image rm` output appears on neither stdout nor stderr, and at `-vv` no log line holds an image reference.
  Verify: the new tests pass.
- [x] 2.5 In `access.rs` end-to-end tests: replace `stops_the_ui_when_the_deployment_fails_late` with a case where `up -d` starts the UI and then fails, asserting the `docker stop` call and that `compose.local.yml` is restored; add a case where `image rm` fails and access still verifies and succeeds. Verify: the tests pass.
- [x] 2.6 README: the `holo docker up` row of the command table and the text about what `up` does; what holo removes and keeps; how to prune by hand (`docker image prune -a`) for images from before this release or kept on purpose; the needs Docker cannot show (a stack that is down without containers, an inactive profile or a Dockerfile that names a local image); that another tag keeps an image; the containerd image-mount check; and the scope of the guards. AGENTS.md: `images.rs` in the layout and `crates/holo/tests/images.rs` in the checks. Verify: `grep -n prune README.md` shows no host-wide prune by `up`.

## 3. Real Docker — no commit

- [x] 3.1 On the development machine (classic image store), with throwaway images and uniquely named containers only, never a Compose stack: check that `docker image rm --no-prune <id>` refuses an image used by a running and by a stopped container, refuses an image with two tags, removes a dangling image and an image with one tag, and keeps an untagged parent of a locally built image. Run the two update cases end to end with plain `docker`: a same-tag pull that leaves the old image without a tag, and a changed tag that leaves the old image with only its old tag; check that holo's choice (run its parsers on the real inspect output) picks exactly the old image. Pull an image by digest: expect no tag in `.RepoTags`, so it is a removable candidate on this store. Check that the inspect formats print what the parsers expect. Remove everything the check made. Record the results for the PR.
- [x] 3.2 Repeat 3.1 in a throwaway `docker:dind` container with the containerd image store turned on. Add: a locally built image with one tag (what `.RepoTags` shows, and that the choice removes it as the specs say); an image pulled by digest (expect a digest reference in `.RepoTags`, which keeps it); and a container with an `image` mount, which the mount check must see. Remove the container and its images afterwards.

## 4. Specs and checks — `docs(openspec): archive stack-image-prune`

- [x] 4.1 Sync the delta specs into `openspec/specs/` and archive the change; verify with `openspec validate --all --strict`.
- [x] 4.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #27, with the archived change and the results of group 3.
- After the maintainer merges it and says go for a release, check on the test server with the release binary and a throwaway stack that an update removes the old image and keeps the others, then clean up.
