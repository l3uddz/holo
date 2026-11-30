# Tasks

## 1. Private directories — `fix(docker): create bind-mount directories with mode 0750`

- [x] 1.1 In `crates/holo-docker/src/mounts.rs`, make `ensure` create missing directories with `DirBuilder`, `recursive(true)` and mode `0o750`, as design §1 describes. Keep the context of its error and the `creating` step line.
- [x] 1.2 Unit tests in `mounts.rs`:
  - a new directory and its new parent have `mode & 0o027 == 0`;
  - an existing `0755` directory keeps its mode;
  - a setgid parent passes its setgid bit on.
- [x] 1.3 End-to-end test in `crates/holo/tests/cli.rs`: `holo docker up` under umask `002` creates `a` in the test's `data_dir` with mode `0750`, and a directory made beforehand with mode `0755` keeps it.

Verify: `cargo test -p holo-docker mounts` and `cargo test -p holo --test cli`.

## 2. Documentation — `docs(docker): say that new data directories are private`

- [x] 2.1 README:
  - in "Bind mounts", say that new directories get mode `0750`;
  - say that a default ACL on `data_dir` is limited by that mode;
  - say how to tighten an existing one: `chmod 750 <data_dir>/<name>`.

Verify: the README text matches the spec.

## 3. Specs and checks — `docs(openspec): archive private-data-dirs`

- [ ] 3.1 Sync the delta spec into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [ ] 3.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #25.
- After the merge and a go for a release, on the test server with the release binary: check the mode of a directory that `up` creates. Do this only with the maintainer's go-ahead, because it needs a deploy.
