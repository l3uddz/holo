# Tasks

## 1. Bind-mount step — `feat(docker): list bind-mount paths under their step`

- [x] 1.1 In `crates/holo-docker/src/mounts.rs`, make `ensure` decide the paths before creating any, log `created <path>` or `exists  <path>` with `detail!`, and return the counts (design §1). In `crates/holo-docker/src/deploy.rs`, make `prepare_host` log the step only when there are bind sources, else the note, and close the step with `done!`.
- [x] 1.2 Unit tests in `mounts.rs` for the report (design §3). Keep the tests of #25.
- [x] 1.3 End-to-end tests in `crates/holo/tests/cli.rs`: "Created and existing paths" and "No bind mounts in the data directory". Update the test that looked for `creating`.

Verify: `cargo test -p holo-docker mounts` and `cargo test -p holo --test cli`.

## 2. Image step — `feat(docker): close the image step with its result`

- [x] 2.1 In `crates/holo-docker/src/images.rs`, make `remove` log each removal with `detail!` and return the count, and make `remove_replaced` close the step (design §2).
- [x] 2.2 Tests: the scenarios "Removed", "Nothing to remove" and "Docker refuses the removal" in `crates/holo/tests/images.rs`, updating the assertions on `removed image`, and a unit test if the module's fakes allow one.

Verify: `cargo test -p holo-docker images` and `cargo test -p holo --test images`.

## 3. Documentation — `docs(cli): show closed steps in the logging example`

- [ ] 3.1 README "Logging": extend the example with the bind-mount step and the image step, closed.

Verify: the example matches the end-to-end tests.

## 4. Specs and checks — `docs(openspec): archive step-results`

- [ ] 4.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [ ] 4.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #64.
- After the merge and a go for a release: with the maintainer's go-ahead, look at the lines of a real `holo docker up` on the test server.
