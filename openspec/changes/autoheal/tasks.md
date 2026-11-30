# Tasks

## 1. Preference — `feat(config): add the autoheal_label preference`

- [x] 1.1 Add `Key::AutohealLabel` to `crates/holo-config/src/key.rs` (design §1), with its description and validation.
- [x] 1.2 Unit tests in `key.rs`, and update the end-to-end test that lists every preference in `crates/holo/tests/cli.rs`.

Verify: `cargo test -p holo-config` and `cargo test -p holo --test cli`.

## 2. Label — `feat(docker): label containers for autoheal when asked`

- [x] 2.1 In `crates/holo-docker/src/deploy.rs` and `labels.rs`, while `autoheal_label` is set, list the services with `config --format json`, and add `<label>: "true"` for each service that does not set the label (design §2). While it is unset, keep today's listing and file.
- [x] 2.2 Unit tests in `labels.rs`, and end-to-end tests in `crates/holo/tests/cli.rs`: "Label on every service", "A service opts out" and "Autoheal off", which keeps today's `docker.log` sequence.

Verify: `cargo test -p holo-docker labels` and `cargo test -p holo --test cli`.

## 3. Override option — `feat(docker): let override name a compose service`

- [x] 3.1 Add `--compose-service <name>` to `holo docker override` in `crates/holo-docker/src/lib.rs` and `overrides.rs` (design §4): refuse it without an edit flag and refuse an invalid name in `check`, write under that Compose service, name it in the log lines and in the error after a rollback.
- [x] 3.2 Unit tests in `overrides.rs`, and end-to-end tests in `crates/holo/tests/cli.rs`: "Helper service opts out", "Compose service without an edit flag", "Invalid Compose service name" and "Compose service the stack does not define".

Verify: `cargo test -p holo-docker overrides` and `cargo test -p holo --test cli override`.

## 4. Template — `feat(docker): add the autoheal template`

- [x] 4.1 Add `crates/holo-docker/src/templates/autoheal.yml` and `Template::Autoheal`, version 1, with the hash pinned in `template_versions_match_their_text` (design §3). Add the next steps in `crates/holo-docker/src/lib.rs`.
- [x] 4.2 Tests:
  - the template's rendering and pin in `scaffold.rs`;
  - `holo docker new core autoheal --template autoheal` and its next steps in `cli.rs`;
  - the unknown-template error, which names `autoheal`.
- [x] 4.3 A read-only check with a real `docker compose config` in a throwaway directory with a unique name:
  - the rendered template with `HOLO_AUTOHEAL_LABEL` and `HOLO_DOCKER_GID` set;
  - again with `HOLO_AUTOHEAL_LABEL` unset (expect the hint);
  - `config --format json` of a service with `labels` as a list (`- autoheal=false`), which must resolve to a map of the user's keys only.

  Run nothing else.
- [x] 4.4 A test in `crates/holo/tests/images.rs` that a service image declared as `repo:tag@sha256:…` is handled by the replaced-image step.

Verify: `cargo test -p holo-docker scaffold` and `cargo test -p holo --test cli`.

## 5. Documentation — `docs(docker): describe autoheal support`

- [ ] 5.1 README:
  - the `autoheal_label` row in the preferences table;
  - a short "Autoheal" section: the template; the preference, and that setting, unsetting or renaming it recreates the containers on the next `up`; opting a service out, and a helper service with `--compose-service`; and that only containers with a healthcheck are restarted.
- [ ] 5.2 AGENTS.md:
  - in "Compatibility", a change of the autoheal template's digest must recheck the Docker API calls in `docker-entrypoint` on autoheal's `main` against the proxy's allow-list, and how `DOCKER_SOCK` takes a TCP address. The image names no source revision, and the repository rebuilds `latest` from `main` every night;
  - mention the autoheal template in the layout.

Verify: the README matches the specs.

## 6. Specs and checks — `docs(openspec): archive autoheal`

- [ ] 6.1 Sync the delta specs into `openspec/specs/` and archive the change. Verify with `openspec validate --all --strict`.
- [ ] 6.2 `mise run ci` passes.

## Workflow follow-up

- Open the PR into `main` that delivers #37.
- After the merge and a go for a release, with the maintainer's go-ahead only: on the test server, add the autoheal template to the `holo` stack, set `autoheal_label`, and deploy. Check that:
  - the labels arrive;
  - the containers are recreated as expected;
  - autoheal starts as non-root and reaches the proxy;
  - the proxy refuses any other call.
