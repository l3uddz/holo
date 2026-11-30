# Tasks

## 1. Share the project name — `refactor(docker): share the compose project name`

- [ ] 1.1 Move `project_name` from `access.rs` to `compose.rs`, with its unit test, and use it from `access.rs`. Verify: `cargo test -p holo-docker` and the `access.rs` end-to-end tests pass unchanged.

## 2. Remove only the images the stack replaced — `fix(docker): remove only the images a stack replaced on up`

- [ ] 2.1 Add `crates/holo-docker/src/images.rs` with the parsers and the pure choice (design 1–3). Verify with unit tests:
  - parsing: a valid line; a `working_dir` with spaces; a missing, extra or duplicate line, an unknown container ID, and an image ID without `sha256:`, which all make the listing invalid;
  - ownership: a container of another directory makes the listing unusable;
  - candidates: an updated image is a candidate, an image still used after is not, a one-off before is ignored, a one-off after counts as use, an empty before list gives none;
  - normalizing: `nginx`, `nginx:1`, `docker.io/library/nginx:1`, `docker.io/example/app:1`, `ghcr.io/example/app:1`, `example/app:1@sha256:…`, `example/app@sha256:…`, and `localhost:5000/app` (a port is not a tag);
  - choice: no tag left; only the stack's own tag with a digest; another tag; two tags; own tag without a digest; a digest-only reference with a tag left;
  - the image-mount check, and the short ID of 12 hex characters.
- [ ] 2.2 Add the runner in `images.rs` (design 4) and call it from `up` in `deploy.rs` (design 5): list before `up -d`, the rest at the end; skip with a warning without a configuration, on another directory, or on an invalid listing; `info` when an image mount keeps the images; `docker image rm --no-prune <id>` one by one through `Cmd::output`. `down` stays as it is. Update the `Cmd::run` comment and the `up` help text in `lib.rs`. Verify: `mise run lint` passes with the complexity limit.
- [ ] 2.3 Update the fake `docker` scripts and expected command lists in `crates/holo/tests/cli.rs`, `access.rs` and `dns.rs`: the fakes print a project `name` in the resolved configuration, answer `ps`, `container inspect`, `image inspect` and `image rm` from per-test files, and log every call; `pull` prints `Pulled`, which the deploy-sequence test expects on stderr. Verify: all existing end-to-end tests pass.
- [ ] 2.4 Add end-to-end tests in `cli.rs`, one per scenario of the three new requirements, plus:
  - the project filter uses the `name` of the resolved configuration (a stack whose `compose.yml` sets `name: edge`, and one whose `.env` sets `COMPOSE_PROJECT_NAME`, both as the fake's resolved `name`);
  - `holo docker up --all` with two stacks that used the same old image: each stack runs its own lists, and the second stack's `image rm` of the already removed image only logs;
  - a malformed after-list keeps every image;
  - `image rm` output appears on neither stdout nor stderr, and no log line holds an image reference.
  Verify: the new tests pass.
- [ ] 2.5 In `access.rs` end-to-end tests: replace `stops_the_ui_when_the_deployment_fails_late` with a case where `up -d` starts the UI and then fails, asserting the `docker stop` call and that `compose.local.yml` is restored; add a case where `image rm` fails and access still verifies and succeeds. Verify: the tests pass.
- [ ] 2.6 README: the `holo docker up` row of the command table and the text about what `up` does; what holo removes and keeps; how to prune by hand (`docker image prune -a`) for images from before this release or kept on purpose; the limit of a stack that is down and has no containers. AGENTS.md: `images.rs` in the layout. Verify: `grep -n prune README.md` shows no host-wide prune by `up`.

## 3. Real Docker — no commit

- [ ] 3.1 On the development machine (classic image store), with throwaway images and uniquely named containers only, never a Compose stack: check that `docker image rm --no-prune <id>` refuses an image used by a running and by a stopped container, refuses an image with two tags, removes a dangling image and an image with one tag, and keeps an untagged parent of a locally built image; and that the three inspect formats print what the parsers expect. Remove everything the check made. Record the results for the PR.
- [ ] 3.2 Repeat 3.1 in a throwaway `docker:dind` container with the containerd image store turned on, and add a container with an `image` mount, to confirm that holo's mount check sees it. Remove the container and its images afterwards.

## 4. Specs and checks — `docs(openspec): archive stack-image-prune`

- [ ] 4.1 Sync the delta specs into `openspec/specs/` and archive the change; verify with `openspec validate --all --strict`.
- [ ] 4.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #27, with the archived change and the results of group 3.
- After the maintainer merges it and says go for a release, check on the test server with the release binary and a throwaway stack that an update removes the old image and keeps the others, then clean up.
