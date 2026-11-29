# Tasks

## 1. Managed files

- [x] 1.1 Add `crates/holo-docker/src/managed.rs` with `Header`, `managed`, `inspect`, `plan` and `replace`, as design.md describes. Give `Template` a `version`, with Dockflare at version 1.
  - Change the first comment of `templates/dockflare.yml`: holo manages the file, its header decides how holo renders it, and changes go in `compose.local.yml` next to it.
  - Make `scaffold::create` write `managed::managed` for `--template`.
  - Add `sha2` to `holo-docker`, and make `tempfile` a normal dependency.

  Unit tests: every case listed for `managed.rs` and `scaffold.rs` in design.md's Tests section, including:
  - CRLF and a missing LF;
  - the field checks;
  - unmanaged large or binary files;
  - managed and unmanaged files behind links, and a FIFO;
  - a file changed before `replace`;
  - the pinned hash, whose failure message says to raise the version.

  End-to-end test in `crates/holo/tests/cli.rs`: `holo docker new core dockflare --template dockflare` writes the header line for the service `dockflare`.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): record the template and its version in managed files`

## 2. Template updates

- [x] 2.1 Add `update_templates` and its report types to `holo-docker`, as design.md describes. In `holo-update`:
  - turn the report into `--check` rows and log lines in `update.rs`, after the plugins;
  - add `--force`, which conflicts with `--check`;
  - add the `holo-docker` dependency.

  End-to-end tests in `crates/holo/tests/update.rs`: every case listed in design.md's Tests section except the hand-off. A fake `docker` on the test `PATH` records each call, so a test can show that `holo update` makes none.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test update`. Commit: `feat(update): update managed template files`

## 3. Hand-off to the new binary

- [x] 3.1 After a self-update, `exec` the new binary with the same arguments and `HOLO_UPDATE_HANDOFF=<installed version>`. In a holo started with the variable:
  - skip holo's own release check when the version matches;
  - otherwise fail with the wrong-version error;
  - fail with the rerun hint when `exec` fails.

  End-to-end tests for the hand-off, as design.md's Tests section lists:
  - the script that records its arguments and the variable;
  - the resumed update with no request for holo's release;
  - the mismatch.

  Update the existing self-update tests, whose scripts now receive the hand-off.

  Verify with `cargo test -p holo --test update`. Commit: `feat(update): finish an update with the new binary`

## 4. Docs

- [x] 4.1 README:
  - **Templates.** In the Dockflare and `holo docker new` sections: a file from `--template` is managed, what its header holds, and that changes go in `compose.local.yml`.
  - **Updating.** Templates, `--force`, the `--check` rows, the hand-off, and that holo never deploys, so run `holo docker up --stack <stack>`.
  - **Adoption.** The procedure from design.md's migration plan. Run it once in a scratch directory, with a temporary `HOLO_CONFIG`, to confirm the commands work as written.
  - **Contributors.** Changing a template means raising its version and the pinned hash, and the change must stay compatible with existing services.
  - **Roadmap.** Remove versioned templates.

  Verify by reading the README against the delta specs. Commit: `docs(readme): describe managed template files`

- [x] 4.2 AGENTS.md: add `managed.rs` to the layout of `holo-docker`, with the rule that changing a template raises its version. Commit: `docs(agents): describe managed template files`

## 5. Integration

- [ ] 5.1 Sync the delta specs into `openspec/specs/service-management` and `updates`, and run `openspec validate --all --strict`. Commit: `docs(openspec): sync the versioned templates specs`
- [ ] 5.2 Run `mise run ci` on the final tree.
- [ ] 5.3 Archive the change with `openspec archive versioned-templates --skip-specs --yes`, mark 5.2 and this task, and validate again. Commit: `docs(openspec): archive the versioned templates change`

## Workflow follow-up

- Open the PR from `feat/20-versioned-templates` into `main` with `Closes #20`.
- Tag `v0.1.0` only after the maintainer's go-ahead.
