# Tasks

## 1. Share the release code (`refactor(update): move the release client to its own crate`)

- [x] 1.1 Create `crates/holo-release` with `github.rs` and the general parts of `release.rs` (version, release and assets, checksum, size-limited reader, which gets its limit as a field), with their tests. Keep the binary-specific parts in `holo-update`. No behaviour changes: `crates/holo/tests/update.rs` passes unchanged.
- [x] 1.2 Move the `owner/name` check from `plugins.rs` to `holo-config`, and use it in `holo plugin add` and in the reader of `release.toml`.
- [x] 1.3 Add the crate to the layout in `AGENTS.md`.

## 2. Add the preference (`feat(config): add template_repos`)

- [ ] 2.1 Add `template_repos` to `key.rs` with its default and validation, and `Config::template_repos()`. Unit tests: the default, two repositories, an empty part, a URL, a duplicate in another case, a name over 140 characters.
- [ ] 2.2 Add the key to `docs/configuration.md`, and the new default to the tests that pin every export: `environment_overrides_file_and_default` in `crates/holo-config/src/lib.rs` and `docker_receives_preferences_and_environment_overrides_them` in `crates/holo/tests/cli.rs`.

## 3. Record a repository in the header (`refactor(docker): record where a managed file comes from`)

- [ ] 3.1 Give `Header` an origin, built-in or repository, and parse and render both forms. Built-in headers stay byte for byte the same. Unit tests: a round trip of both forms, and each malformed form, such as `repo=` with an integer version.
- [ ] 3.2 Route every check for a built-in template in `infra.rs`, `networks.rs`, `deploy.rs`, `overview.rs` and `upgrade.rs` through one function. Test that a file with `repo=… template=caddy` is no infra template, adds no template network and gets no Caddy version warning.
- [ ] 3.3 Make template versions text in `TemplateReport`, the overview and `holo tui`. The screen stays the same for built-in templates.

## 4. Read template repositories (`feat(docker): read templates from repositories`)

- [ ] 4.1 Add `crates/holo-docker/src/repos.rs` as design.md describes, with unit tests: an archive with other files, a path with `..`, a link, a duplicate entry, a file over 256 KiB that leaves the other templates valid, text that is not UTF-8, a missing or bad `template.toml`, an unknown key, a built-in name, the text `holo.ingress.controller`, a damaged gzip stream. Add `tar`, `flate2` and `toml` to the crate.
- [ ] 4.2 Add the lookup: built-in first, list order, stop on a failure, `<owner>/<repo>/<template>`, and the error for a repository that is not listed.
- [ ] 4.3 Add `holo docker templates` with `--json`, and add it to `PANE_COMMANDS` in `crates/holo-tui/src/action.rs`, which `palette_covers_the_cli` checks. End-to-end tests against a local server: the order, a template hidden by a valid and by an invalid one, a failed first repository with exit code 1, and no request for a repository outside the list.

## 5. Questions and text of a template (`feat(docker): add template questions`)

- [ ] 5.1 Add `crates/holo-docker/src/questions.rs`: the rules of `template.toml`, `when`, defaults, `--set`, and the prompts with input, output and terminal as arguments. Unit tests for each rule and scenario of the delta spec, such as a numeric choice value that wins over a number, an invalid answer, and the end of the input.
- [ ] 5.2 Add `crates/holo-docker/src/render.rs` with `minijinja`: the tag rule, `true` and `false`, the limits. Unit tests: both branches, `${#LIST}` and `{# text #}` unchanged, the forbidden label from an answer, a missing name, an answer that holds `[[ name ]]`, `{{upstreams 32400}}`, `raw`, CRLF, each forbidden tag, text beside a tag, and a result over 1 MiB. Check `mise run deny`.
- [ ] 5.3 Add `questions` to `holo docker templates --json`.

## 6. Create a service from a repository (`feat(docker): create services from community templates`)

- [ ] 6.1 Add `crates/holo-docker/src/template_check.rs`: the Compose command in a temporary folder, the rules for service names, and the access list. Unit tests on captured Compose JSON for both forms of ports and volumes, `$NAME` and `~` sources, `..` after `${HOLO_DATA_DIR}/`, a helper name over 63 characters, and every kind of access. Test that a text over 64 KiB does not block, and that the folder is gone afterwards. Make `tempfile` a normal dependency.
- [ ] 6.2 Make `--template` take text, add `--set`, ask the questions, and create the service with its three first lines. Before that, store the values of `variable` questions in one write, with a new function in `holo-config`. Test a failure of each of the two writes. Make the local checks before any request. Refuse `infra`, and leave out the hint to use it when no other stack is registered. Refuse a rendered file over 1 MiB.
- [ ] 6.3 Extend `check_compose_names` to the names of repository templates, new and existing, also for `--image`. Warn and go on when Compose cannot read an existing file. Keep `managed_names` for built-in templates only.
- [ ] 6.4 Run the convention checks for services from a repository, and not for built-in templates.
- [ ] 6.5 End-to-end tests in `crates/holo/tests/` with a local server and a fake `docker`: each scenario of the delta specs `community-templates`, `service-management` and `stack-deployment`. Each refusal leaves the stack folder unchanged. Move the `--template traefik` case out of the usage errors in `cli.rs`: it now exits with 1 after a lookup. Test that a value of a `variable` question appears in no output, also with `-vv`, and neither does a rejected `--set`. Run the prompts in a pseudo-terminal, as the existing terminal tests do, or test them in 5.1 if there are none.
- [ ] 6.6 Add a test in `crates/holo/tests/docker_real.rs` that creates a service from a served template with real Compose, once for each answer of a choice, and checks the files and the access list.

## 7. Change answers (`feat(docker): add configure for template answers`)

- [ ] 7.1 Add `holo docker configure` with `--set` and `--force`, from the code of `new` and the safe rewrite of `managed.rs`. End-to-end tests: each scenario of the delta spec, and that a refusal changes no file. Leave the service itself out of `check_compose_names`, and test a kept, a new and a conflicting helper. Add the command to `acts_on_stack_files`.
- [ ] 7.2 In `crates/holo-tui/src/action.rs`, run `docker new` with a template and `docker configure` in the terminal. The form gives `--template=<value>` as one word. In `palette.rs`, prefill the service of `docker configure`, and leave `--set` out of both forms. Unit tests for each, and for `docker new --image` in the pane.

## 8. Check for authors (`feat(docker): add a check for template authors`)

- [ ] 8.1 Add `holo docker templates check <folder>` and the combinations of answers, and add it to `PANE_COMMANDS`. Unit tests for the combinations: `when`, equal results, and the limit of 256. End-to-end tests with a fake `docker`: each scenario of the delta spec.
- [ ] 8.2 Extend the test in `docker_real.rs`: check the folder of the test templates with the real Compose.

## 9. Update files from repositories (`feat(update): update community template files`)

- [ ] 9.1 Extend `upgrade.rs` with the decision table of design.md. Pass one release client to the plugin and template steps. Unit tests for each row of the table.
- [ ] 9.2 End-to-end tests in `crates/holo/tests/update.rs`: each scenario of the delta spec `updates`, including the number of requests, `--check`, `--force`, a rate limit, a hand-off from a self-update, a new question with and without a default, a choice that is gone, a renamed question, a `variable` question that is set and one that is not, and a template that fails for one answer.

## 10. Docs (`docs(docker): describe community templates`)

- [ ] 10.1 Add `docs/templates.md`: find a template, create a service, answer its questions, change the answers, override it, update it, add a repository and what that trust means, write and publish a template, and what to do if something goes wrong. Say to authors: text answers go between double quotes, secrets are `variable` questions, `[[` in other uses needs `raw`, a new helper service needs a major release, run `holo docker templates check` in CI, and controllers belong in holo. Add it to `docs/README.md` and `docs/SUMMARY.md`, with the new terms.
- [ ] 10.2 Update `docs/services.md`, `docs/updating.md`, the README roadmap, the agent topics that name templates, and the layout and rules in `AGENTS.md`.

## 11. Finish

- [ ] 11.1 Sync the delta specs into `openspec/specs/`, archive the change, and run `openspec validate --all --strict`.
- [ ] 11.2 Run `mise run ci`.
