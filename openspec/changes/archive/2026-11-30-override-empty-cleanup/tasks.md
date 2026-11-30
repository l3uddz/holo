# Tasks

## 1. Lines — `fix(docker): drop the empty service after the last unset`

- [x] 1.1 In `crates/holo-docker/src/local_yaml.rs`, make `unset` also remove the service's header, and then the header of `services`, when nothing but blank lines or removed lines is left in their blocks (design §1).
- [x] 1.2 Unit tests in `local_yaml.rs` (design §3).

Verify: `cargo test -p holo-docker local_yaml`.

## 2. File — `fix(docker): delete an override file that is left empty`

- [x] 2.1 In `crates/holo-docker/src/overrides.rs`, delete the file when the new text holds only blank lines, log it, and put the file back on a rollback (design §2).
- [x] 2.2 End-to-end tests in `crates/holo/tests/cli.rs`: "Last label removed", "A comment keeps the file" and "Rollback after the delete". Update the tests that expected a remaining file.
- [x] 2.3 README: one line in the flags list of `holo docker override`.

Verify: `cargo test -p holo --test cli override`.

## 3. Specs and checks — `docs(openspec): archive override-empty-cleanup`

- [x] 3.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [x] 3.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #71.
