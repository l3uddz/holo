# Tasks

## 1. Templates — `feat(docker): add healthchecks to the template services`

- [x] 1.1 Add the healthchecks and flags of design §1 to `crates/holo-docker/src/templates/dockflare.yml`, `caddy.yml` (its socket proxy only) and `autoheal.yml`. Raise the versions to 5, 3 and 2, and pin the new hashes in `template_versions_match_their_text`.
- [x] 1.2 Tests in `scaffold.rs` (design §4), and update the tests in `crates/holo/tests/cli.rs` that name a template version.
- [x] 1.3 A read-only `docker compose config` of each rendered template, in a throwaway directory with a unique name. Run nothing else.

Verify: `cargo test -p holo-docker scaffold` and `cargo test -p holo --test cli`.

## 2. Documentation — `docs(docker): describe the healthchecks of the templates`

- [x] 2.1 README:
  - in the Autoheal section, which template services have a healthcheck, and why Caddy has none;
  - an update note for each template: the version, and that `up` recreates the changed containers;
  - a warning that an override of `command` must keep the new flags.

Verify: the README matches the specs.

## 3. Specs and checks — `docs(openspec): archive template-healthchecks`

- [x] 3.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [x] 3.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #70.
- After the merge and a release, with the maintainer's go-ahead only, run the server check of design §4.
