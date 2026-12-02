# Tasks

## 1. Namespace preference

- [ ] 1.1 Add `Key::Namespace` to `holo-config/src/key.rs`: in `ALL`, with no default, the DNS-label validation (1 to 32 characters of `a-z`, `0-9` and `-`, starting and ending with a letter or digit) and its error text. Verify with unit tests for valid and invalid values, and a `cli.rs` test for `holo config set namespace Bob` and for `bob-`. Commit `feat(config): add the namespace preference`.
- [ ] 1.2 Derive the defaults of `docker_network`, `tunnel_network` and `direct_network` from the namespace in `holo-config/src/lib.rs`, with the source `default`, and let explicit values win. Add `Config::require_own_data_dir`. Verify with unit tests in `lib.rs` and a `cli.rs` test that checks the exported `HOLO_*` variables with and without a namespace. Commit `feat(config): derive network defaults from the namespace`.
- [ ] 1.3 Call `require_own_data_dir` at the start of `holo docker up`, `holo backup create` and `holo restore`. Verify with `cli.rs` and `backup.rs` tests: a namespace without `data_dir` fails before any changing `docker` command, and a namespace with `data_dir` set works. Commit `feat(config): require an own data folder in a namespace`.

## 2. Compose names and labels

- [ ] 2.1 Give `Stack` the namespace. Make `compose::command_with_files` add `-p <ns>-<folder project>` only when a namespace is set, and add `holo.namespace` in `labels.rs` only then. Verify with unit tests in `compose.rs` and `labels.rs` that the arguments and files are byte for byte the same without a namespace, and a `cli.rs` test of the fake `docker` arguments with `namespace` set. Commit `feat(docker): name compose projects and labels after the namespace`.
- [ ] 2.2 Refuse a stack with a top-level `name:` in `compose.yml` or `COMPOSE_PROJECT_NAME` in `.env` when a namespace is set, before any `docker` command. Verify with `cli.rs` tests for both settings, with and without a namespace. Commit `feat(docker): refuse hand-set project names in a namespace`.
- [ ] 2.3 Refuse infra templates, the registration of `infra`, and `up infra` when a namespace is set (`infra.rs`, `scaffold.rs`, `stacks.rs`). Verify with `cli.rs` tests that check the error and that no file is written. Commit `feat(docker): keep the infra stack to the setup without a namespace`.

## 3. Checks before up

- [ ] 3.1 Add the `holo.managed=true` listing and its parser to `project.rs`. Add the setup check for every setup, and the old project check for namespaced setups, as pure decisions with unit tests: links, nested stacks, vanished and unreadable folders, one-offs, and labels with a missing or other namespace. Wire them into `deploy.rs` after the project folder check. Update the command order in the `cli.rs` up tests, and add tests for each refusal and for "no further docker command". Commit `feat(docker): refuse containers of another setup before up`.
- [ ] 3.2 Add the route controller check for namespaced setups in `ingress.rs` and `deploy.rs`. It reads `{{.Networks}}`, compares names exactly, exempts a stack that defines its own controller, and refuses before the ingress file is written. Verify with unit tests of the decision, and `cli.rs` tests for another setup's controller only, an own controller, and a setup without a namespace (no new command). Commit `feat(docker): require this setup's controller for routes in a namespace`.
- [ ] 3.3 Run the project folder check in `access.rs` before `stop_service`. Verify with a test in `crates/holo/tests/access.rs` where the project has a container of another folder and no `docker stop` runs. Commit `fix(docker): check the project folders before access stops a service`.

## 4. TUI and backups

- [ ] 4.1 Filter the TUI overview in `overview.rs` by `holo.namespace`, as D7 says. Verify with unit tests of the filter, and an overview test with a same-named stack of another namespace. Commit `feat(docker): show only this setup's containers in the overview`.
- [ ] 4.2 Label each helper with `holo.helper.uid=<uid>`, taken from `/proc/self`, and make `helper::sweep` kill only the user's own helpers and note helpers of unknown owner. Verify with unit tests and `crates/holo/tests/backup.rs` tests for own, other and unlabelled helpers. Commit `fix(backup): sweep only the user's own backup helpers`.

## 5. Docs and specs

- [ ] 5.1 Add a "Shared hosts" section to `docs/configuration.md` with what the namespace changes, what each user brings (own domain, `data_dir` outside the other setup's, own `backup_remote` folder), and the migration steps (projects, app data, named volumes, autoheal). Update `docs/stacks.md`, `docs/routes.md`, `docs/backup.md` and `docs/upgrade-notes.md`, which covers the setup check and stale helpers from older holo versions. Verify with `mise run docs` and `mise run links`. Commit `docs(docs): explain namespaces on shared hosts`.
- [ ] 5.2 Add the `shared-host` capability to the spec list in `AGENTS.md` and the new checks to the module notes. Verify by reading the result. Commit `docs(agents): describe the shared-host capability`.
- [ ] 5.3 Run `mise run ci` and `openspec validate --all --strict`. Both must pass.

## Workflow follow-up

- Sync the delta specs into `openspec/specs/`, archive the change in the same PR, then ask for review.
- After release, check on the test server with two throwaway users only after the maintainer agrees.
