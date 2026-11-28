# Tasks

## 1. Include the local override

- [x] 1.1 Detect a regular `compose.local.yml` in each service directory (`stack.rs`), render such a service as one include entry with a `path` list (`compose.rs`), and add ` (+ compose.local.yml)` to its debug include line (`deploy.rs`). Add unit tests for a regular file, a directory of that name, and a disabled service with an override, and check that the existing byte-exact tests in `compose.rs` still pass unchanged. Verify with `cargo test -p holo-docker`. Commit: `feat(docker): include a service's compose.local.yml`
- [x] 1.2 Add end-to-end tests in `crates/holo/tests/cli.rs`: `holo docker config` writes the `path` list for a service with `compose.local.yml` and the plain line for one without, and `holo -v docker config` logs `compose.local.yml` on that service's include line. Verify with `cargo test -p holo --test cli`, and also run a real `docker compose config` on the generated files in a temporary stack to confirm that `labels: !reset {}` in `compose.local.yml` clears the template's labels while holo's labels remain, that `./site` in the override resolves to the service directory, and that an empty override is accepted. Run no `docker` command that changes containers, images, or networks. Commit: `test(docker): cover compose.local.yml end to end`
- [x] 1.3 Update README.md: add `compose.local.yml` to the stack layout tree, describe it under generated files and Compose merging (with `!reset` and `!override`), say that `compose.override.yml` is not loaded for services, and suggest a `.gitignore` entry for stacks that several hosts deploy. State the minimum Compose versions for the `path` list form of `include` and for `!reset` and `!override`, taken from Compose's release notes. Add a migration note: before upgrading, rename or remove any `compose.local.yml` in a service directory that is not meant for holo. Verify with `mise run check` (typos and formatting). Commit: `docs(readme): describe the per-service compose.local.yml`
- [x] 1.4 Add `compose.local.yml` to the stable layout list in the Compatibility section of AGENTS.md. Verify with `mise run check`. Commit: `docs(agents): list compose.local.yml in the stable layout`

## 2. Point the template to the override

- [ ] 2.1 Add one comment line to the `holo docker new` template header that names `compose.local.yml` as the place for changes on one host (`scaffold.rs`), and extend the template unit test to assert the line and that no `compose.local.yml` is created. Mention the file in the README section on `holo docker new`. Verify with `cargo test -p holo-docker`. Commit: `feat(docker): point the service template to compose.local.yml`

## 3. Specs and checks

- [ ] 3.1 Sync the delta specs of this change into `openspec/specs/compose-generation/spec.md` and `openspec/specs/service-management/spec.md`, and verify with `openspec validate --all --strict`. Commit: `docs(openspec): sync the local override specs`
- [ ] 3.2 Run `mise run ci` and verify that it passes. No commit.

## Workflow follow-up

- Push `feat/3-local-override` and open a pull request into `main` that closes #3. A human reviews and merges it.
- Archive the change with `openspec archive local-override-file` once the maintainer agrees, then check `openspec validate --all --strict` again.
