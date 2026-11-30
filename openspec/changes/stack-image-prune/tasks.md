# Tasks

## 1. Share the project name — `refactor(docker): share the compose project name`

- [ ] 1.1 Move `project_name` from `access.rs` to `compose.rs`, with its unit test, and use it from `access.rs`. Verify: `cargo test -p holo-docker` and the `access.rs` end-to-end tests pass unchanged.

## 2. Remove only the images the stack replaced — `fix(docker): remove only the images a stack replaced on up`

- [ ] 2.1 Add `crates/holo-docker/src/images.rs`: the parser of `docker container inspect --format '{{.Image}} {{.Config.Image}}'` lines, the pure choice of the images to remove (noted before, unused after), the short ID, and the runner that lists, inspects and removes through `Cmd::output`. Verify with unit tests: an updated image is chosen, an image still used after is kept, an empty before list chooses nothing, a line without a name falls back to the ID, and the short ID is 12 hex characters.
- [ ] 2.2 In `deploy.rs`, replace `docker image prune -a -f` in `up`: list right before `up -d`, list again and remove at the end; skip the step with a warning when the configuration was not read or a list fails; skip the second list when the first is empty. `down` stays as it is. Verify: `cargo clippy` passes with the complexity limit.
- [ ] 2.3 Update the fake `docker` scripts and expected command lists in `crates/holo/tests/cli.rs`, `access.rs` and `dns.rs`: the fakes print a project `name` in the resolved configuration, answer `ps -a -q` and `container inspect` from test files, and log `image rm`; `pull` prints `Pulled`, which the test of the deploy sequence expects on stderr. Move `stops_the_ui_when_the_deployment_fails_late` in `access.rs` to a failing `up -d`. Verify: all end-to-end tests pass.
- [ ] 2.4 Add end-to-end tests in `cli.rs` for each scenario of "Remove the images the stack replaced": an update removes the old ID and logs `removed image … (…)`; unrelated images are never named and no `image prune` runs; a refused `image rm` keeps `up` successful; a first deploy runs no `container inspect`; a failing `ps` warns and `up` succeeds; a configuration that cannot be read runs no `ps` for images and no `image rm`; `down` runs no `image rm`. Verify: the new tests pass.
- [ ] 2.5 README: the `holo docker up` row of the command table, the text about what `up` does, and a note that images left from before this release, or by other tools, stay until the operator runs `docker image prune -a`. Update the AGENTS.md layout with `images.rs`. Verify: the README describes no host-wide prune (`grep -n prune README.md`).

## 3. Specs and checks — `docs(openspec): archive stack-image-prune`

- [ ] 3.1 Sync the delta specs into `openspec/specs/` and archive the change; verify with `openspec validate --all --strict`.
- [ ] 3.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #27, with the archived change.
- After the maintainer merges it and says go for a release, run a live check on the test server with the release binary and a throwaway stack: update an image tag and confirm that `up` removes the old image by ID, keeps an unrelated image and an image that another container uses, and that the IDs match with the host's image store. Clean up everything the check made.
