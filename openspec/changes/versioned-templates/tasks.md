# Tasks

## 1. Managed files

- [ ] 1.1 Add `crates/holo-docker/src/managed.rs` with `Header`, `managed`, `inspect` and `plan`, as design.md describes. Give `Template` a `version`, and Dockflare version 1.
  - Change the first comment of `templates/dockflare.yml`: the file is managed by holo, and changes go in `compose.local.yml` next to it, which `holo update` never touches.
  - `scaffold::create` writes `managed::managed` for `--template`.
  - Add `sha2` to `holo-docker`.

  Unit tests:
  - the header round trip; a missing field, an extra field, a wrong order, a non-number version, and an uppercase or short checksum;
  - the checksum covers the body only, so changing the header's version doesn't change it;
  - `plan` gives each `Action`: equal, newer and older versions, an edited body, and an unknown template;
  - the pin of Dockflare's version and template hash, with a failure message that says to raise the version;
  - `create` with `--template` writes a header that `inspect` accepts as unedited, and `--image` writes none.

  End-to-end test in `crates/holo/tests/cli.rs`: `holo docker new core dockflare --template dockflare` writes the header line for the service `dockflare`.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): record the template and its version in managed files`

## 2. Template updates

- [ ] 2.1 Add `update_templates` and `Templates` to `holo-docker`, as design.md describes. In `holo-update`:
  - call it from `update.rs` after the plugins;
  - add `--force` to `UpdateArgs`;
  - add the `holo-docker` dependency.

  End-to-end tests in `crates/holo/tests/update.rs`. Each test registers a stack with `holo stack add`, and writes managed files with an older version and a valid checksum:
  - `holo update` rewrites an unedited file to the current template, keeps the service name, logs the hint to run `holo docker up`, and exits with 0;
  - an edited file is left unchanged, with an error that names it and `compose.local.yml`; another service in the same stack is still updated, and the exit code is 1;
  - `--force` rewrites the edited file;
  - `--check` prints the aligned rows for an older, an equal, an edited, an unknown-template and a malformed file, and changes no file;
  - a file without a header, and a disabled service's managed file, behave as design.md says;
  - a registered stack whose directory is missing gives a warning, and the command still exits with 0.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test update`. Commit: `feat(update): update managed template files`

## 3. Hand-off to the new binary

- [ ] 3.1 After a self-update, run the new binary with the same arguments and `HOLO_UPDATE_HANDOFF=1`, and return its exit code. With `HOLO_UPDATE_HANDOFF` set, fail instead of replacing holo again.

  End-to-end tests:
  - the archive's script writes its arguments and `HOLO_UPDATE_HANDOFF` to a file and exits with 3, and `holo update -v --force` installs it and exits with 3, after the script has recorded `-v update --force` and `1`;
  - with `HOLO_UPDATE_HANDOFF=1` and a newer release, holo fails with the wrong-version error and leaves its binary unchanged;
  - the existing self-update tests still pass, with scripts that accept the hand-off.

  Verify with `cargo test -p holo --test update`. Commit: `feat(update): finish an update with the new binary`

## 4. Docs

- [ ] 4.1 README:
  - In the Dockflare and `holo docker new` sections: a file from `--template` is managed, its header, and that changes go in `compose.local.yml`.
  - In the updating section: templates, `--force`, the `--check` rows, the hand-off, and that holo never deploys, so run `holo docker up`.
  - How to adopt a service created before this change, from design.md's migration plan.
  - For contributors: changing a template means raising its version and the pinned hash, and the change must stay compatible with existing services.
  - Remove versioned templates from the roadmap.

  Verify by reading the README against the delta specs. Commit: `docs(readme): describe managed template files`

- [ ] 4.2 AGENTS.md: add `managed.rs` to the layout of `holo-docker`, with the rule that a template change raises its version. Commit: `docs(agents): describe managed template files`

## 5. Integration

- [ ] 5.1 Sync the delta specs into `openspec/specs/service-management` and `updates`, and run `openspec validate --all --strict`. Commit: `docs(openspec): sync the versioned templates specs`
- [ ] 5.2 Archive the change with `openspec archive versioned-templates --skip-specs --yes`, mark this task and 5.3, and validate again. Commit: `docs(openspec): archive the versioned templates change`
- [ ] 5.3 Run `mise run ci` on the final tree.

## Workflow follow-up

- Open the PR from `feat/20-versioned-templates` into `main` with `Closes #20`.
- Tag `v0.1.0` only after the maintainer's go-ahead.
