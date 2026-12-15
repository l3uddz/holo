# Tasks

## 1. Share the release code (`refactor(update): move the release client to its own crate`)

- [ ] 1.1 Create `crates/holo-release` with `github.rs` and the general parts of `release.rs` (version, release and assets, checksum, size-limited reader), with their tests. Keep the binary-specific parts in `holo-update`. No behaviour changes: `crates/holo/tests/update.rs` passes unchanged.
- [ ] 1.2 Move the `owner/name` check from `plugins.rs` to `holo-config`, and use it in `holo plugin add`.
- [ ] 1.3 Add the crate to the layout in `AGENTS.md`.

## 2. Add the preference (`feat(config): add template_repos`)

- [ ] 2.1 Add `template_repos` to `key.rs` with its default and validation, and `Config::template_repos()`. Unit tests: the default, two repositories, an empty part, a URL, a duplicate in another case, a name over 140 characters.
- [ ] 2.2 Add the key to `docs/configuration.md` and to the config tests in `crates/holo/tests/cli.rs`.

## 3. Record a repository in the header (`refactor(docker): record where a managed file comes from`)

- [ ] 3.1 Give `Header` an origin, built-in or repository, and parse and render both forms. Built-in headers stay byte for byte the same. Unit tests: a round trip of both forms, and each malformed form, such as `repo=` with an integer version.
- [ ] 3.2 Route every check for a built-in template in `infra.rs`, `networks.rs`, `deploy.rs`, `overview.rs` and `upgrade.rs` through one function. Test that a file with `repo=… template=caddy` is no infra template, adds no template network and gets no Caddy version warning.
- [ ] 3.3 Make template versions text in `TemplateReport`, the overview and `holo tui`. The screen stays the same for built-in templates.

## 4. Read template repositories (`feat(docker): read templates from repositories`)

- [ ] 4.1 Add `crates/holo-docker/src/repos.rs` as design.md describes, with unit tests: an archive with other files, a path with `..`, a link, a duplicate entry, a file over the limit, text that is not UTF-8, a missing or bad `template.toml`, a built-in name, a damaged gzip stream.
- [ ] 4.2 Add the lookup: built-in first, list order, stop on a failure, `<owner>/<repo>/<template>`, and the error for a repository that is not listed.
- [ ] 4.3 Add `holo docker templates` with `--json`. End-to-end tests against a local server: the order, a hidden template, a failed repository with exit code 1, and no request for a repository outside the list.

## 5. Create a service from a repository (`feat(docker): create services from community templates`)

- [ ] 5.1 Add `crates/holo-docker/src/template_check.rs`: the Compose command, the rules for service names and the controller label, and the access list. Unit tests on captured Compose JSON for both port forms, both volume forms, `..` after `${HOLO_DATA_DIR}/`, and every kind of access.
- [ ] 5.2 Make `--template` take text, and create the service. Make the local checks before any request. Refuse `infra`.
- [ ] 5.3 Extend `check_compose_names` to the names of repository templates, new and existing, also for `--image`.
- [ ] 5.4 Run the convention checks for services from a repository, and not for built-in templates.
- [ ] 5.5 End-to-end tests in `crates/holo/tests/` with a local server and a fake `docker`: each scenario of the delta specs `community-templates`, `service-management` and `stack-deployment`. Each refusal leaves the stack folder unchanged.
- [ ] 5.6 Add a test in `crates/holo/tests/docker_real.rs` that creates a service from a served template with real Compose and checks the access list.

## 6. Update files from repositories (`feat(update): update community template files`)

- [ ] 6.1 Extend `upgrade.rs` with the decision table of design.md. Pass one release client to the plugin and template steps. Unit tests for each row of the table.
- [ ] 6.2 End-to-end tests in `crates/holo/tests/update.rs`: each scenario of the delta spec `updates`, including the number of requests, `--check`, `--force`, a rate limit and a hand-off from a self-update.

## 7. Docs (`docs(docker): describe community templates`)

- [ ] 7.1 Add `docs/templates.md`: find a template, create a service, override it, update it, add a repository and what that trust means, publish a repository, and what to do if something goes wrong. Add it to `docs/README.md` and `docs/SUMMARY.md`, with the new terms.
- [ ] 7.2 Update `docs/services.md`, `docs/updating.md`, the README roadmap, the agent topics that name templates, and the layout and rules in `AGENTS.md`.

## 8. Finish

- [ ] 8.1 Sync the delta specs into `openspec/specs/`, archive the change, and run `openspec validate --all --strict`.
- [ ] 8.2 Run `mise run ci`.
