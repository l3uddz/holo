# Tasks

Every commit passes `mise run ci` on its own, because merge commits keep each one in the history of `main`.

## 1. Flat stack layout

Commit: `feat(docker): move services to a flat stack layout`

- [ ] 1.1 `stack.rs`:
  - remove `Group`;
  - make services the visible folders in the root that hold `compose.yml`, sorted by `<name>/compose.yml`, with the id `<name>`;
  - add the `.holo-stack` marker to `is_stack`;
  - make `Stack::open` refuse a root with a `core` or `app` folder that has no `compose.yml` of its own, with the move hint.
- [ ] 1.2 `compose.rs`: include `./<name>/compose.yml`, and the `path` list with `compose.local.yml`.
- [ ] 1.3 `address.rs`: accept only `<name>` and `<stack>/<name>`, and make `Found::id` `<stack>/<name>`.
- [ ] 1.4 `stacks.rs`:
  - `holo stack new` writes `.holo-stack` and no folders;
  - remove `check_reserved`;
  - `enclosing_stack` checks the parent directory;
  - the strict reads and `unfinished_services` use the visible folders in the root;
  - the "not a stack" error names `holo stack new`.
- [ ] 1.5 `scaffold.rs` and `lib.rs`:
  - `create(stack, name, source)` writes `<name>/compose.yml`;
  - the `--image` header line drops the group;
  - remove `--core`.
- [ ] 1.6 Follow the ids in `upgrade.rs`, `overrides.rs`, `access.rs`, `dns.rs` and `deploy.rs`, and in their messages.
- [ ] 1.7 Tests:
  - move every unit and end-to-end fixture to the flat layout (`cli.rs`, `access.rs`, `dns.rs`, `images.rs`, `update.rs`);
  - add tests for the old-layout refusal (`up`, `ls`, `stack add`, and empty `app/`), a service named `app`, the marker on `stack new`, `stack add` of an empty marked folder and of a folder that is no stack, an address with a group, and `--core` as an unknown argument.

## 2. Infra templates

Commit: `feat(docker): mark dockflare, caddy and autoheal as infra templates`

- [ ] 2.1 Add `Template::is_infra()` in `scaffold.rs`, matching each variant without a wildcard. All three return `true`.
- [ ] 2.2 Add `crates/holo-docker/src/infra.rs` with:
  - `NAME`;
  - the test of whether a service comes from a known template, through `managed::inspect`, which skips an inspect error with a `debug!` line;
  - `existing(config, template)`: enabled and disabled services, skipping unreadable stacks with a `debug!` line;
  - `misplaced(stack)`: enabled services only.
- [ ] 2.3 Unit tests:
  - a managed file counts, also with an edited body;
  - a file without the header, or with an unknown template name, does not count;
  - a header that cannot be parsed is skipped;
  - a disabled service counts for `existing` but not for `misplaced`;
  - an unreadable stack is skipped.

## 3. The infra stack for new template services

Commit: `feat(docker): create infra template services in the infra stack`

- [ ] 3.1 Split the creating part of `stacks::new_stack` (checks, folder, marker, registration) from its log lines, and add `infra::ensure`. It logs that it created and registered `infra` for the host-wide services.
- [ ] 3.2 Make `holo_docker::run` take `Config` by value, and update `main.rs`.
- [ ] 3.3 In `new_service`, for an infra template:
  - choose the stack through `infra.rs`, without `target::unknown`, `ensure_registered` or `only_stack`;
  - refuse an address that names a stack other than `infra`;
  - run the `public_domain`, DNS-label and cross-stack name checks before `infra::ensure`;
  - let `stacks::services_elsewhere` take an optional root to leave out.
- [ ] 3.4 Make `only_stack` leave `infra` out of the choice and of the names it lists. Add its error for `infra` as the only stack.
- [ ] 3.5 Fixtures that run `new --template` get `HOME` or `stacks_dir`, or a stack registered as `infra`: `cli.rs`, `access.rs`, and `update.rs`'s `probe`.
- [ ] 3.6 End-to-end tests in `cli.rs`:
  - the stack is made on demand;
  - no stack is registered;
  - `infra/caddy` with `infra` unregistered;
  - the folder already exists;
  - a failed check creates no stack;
  - `infra` is registered elsewhere;
  - `media/caddy --template caddy` is refused;
  - `--image` leaves `infra` out;
  - `infra` is the only stack;
  - `infra/tool --image` is accepted.

## 4. One service per infra template

Commit: `feat(docker): refuse a second service of an infra template`

- [ ] 4.1 Refuse an infra template while `infra::existing` finds a service from it. This is step 2 of the design, after the address check. The error names that service.
- [ ] 4.2 End-to-end tests:
  - a second Dockflare is refused, with the existing one enabled and with it disabled;
  - Caddy next to an existing Dockflare is allowed;
  - an app with a header that cannot be parsed does not block the check.

## 5. Order of the infra stack

Commit: `feat(docker): run the infra stack first on up and last on down`

- [ ] 5.1 Add an `Order` (`InfraFirst`, `InfraLast`) to `target::select`. It applies only when no stack is named. `up`, `config` and `ls` use `InfraFirst`, and `down` uses `InfraLast`.
- [ ] 5.2 Unit tests in `target.rs`. End-to-end tests:
  - `up` and `down` with `apps`, `infra` and `media`;
  - `ls` with `infra/` first;
  - named stacks keep the order given.

## 6. Infra template services outside infra

Commit: `feat(docker): refuse up of infra template services outside infra`

- [ ] 6.1 Add `infra::check(name, stack)` with the error and the move steps. Call it in `lib.rs::up` before `Deployment::new` and before the empty-stack note, and in `access::checks` right after the service is found.
- [ ] 6.2 In `lib.rs`, make `holo docker config` log the same facts as a warning before it validates. `down` does not check.
- [ ] 6.3 End-to-end tests:
  - `up base` is refused with no `docker` command, not even `docker context inspect`;
  - a bare `up` deploys `infra`, then fails at `base`;
  - a disabled template service deploys;
  - an edited template file is refused;
  - a header that cannot be parsed does not refuse;
  - `config` warns and validates;
  - `down` works;
  - `access` fails before any request to the fake Cloudflare API.

## 7. Template comments and next steps

Commit: `docs(docker): name the infra stack in the template comments`

- [ ] 7.1 Change the comments of `dockflare.yml`, `caddy.yml` and `autoheal.yml` as the design lists, and say once in each that holo keeps it in the infra stack.
- [ ] 7.2 Raise the versions to Dockflare 7, Caddy 5 and autoheal 4. Pin the new hashes in `template_versions_match_their_text`, and the `version=` values in the end-to-end tests.
- [ ] 7.3 Change Caddy's next step 5 to `holo docker new <stack>/<name> --image <image> --direct <port>`. Update the next-steps tests, which now expect `holo docker up infra`.
- [ ] 7.4 Check that the resolved Compose configuration of each template is unchanged, apart from the managed header line. Use `docker compose config` in a temporary stack with a unique name.

## 8. Documentation

Commit: `docs(readme): describe the flat layout and the infra stack`

- [ ] 8.1 README:
  - the flat layout and the `.holo-stack` marker;
  - the address forms;
  - `holo docker new` without `--core`;
  - the infra stack and which templates are infra templates;
  - the order on `up` and `down`;
  - the default stack of `new`;
  - `update --check` ids;
  - the migration note from the design, with the dangling-volume caution.

  Keep it short, because the docs move to a wiki later.
- [ ] 8.2 AGENTS.md:
  - the layout of `address.rs` and the new `infra.rs`;
  - the Compatibility section, which pins the flat layout, the marker and the include order in place of `core/*` and `app/*`;
  - the rule that a new template must choose `is_infra`.

## 9. Specs and checks

- [ ] 9.1 Bring the delta specs in line with any wording the code ended up with. Run `openspec validate --all --strict`.
- [ ] 9.2 Run `mise run ci`.
- [ ] 9.3 Archive the change with `openspec archive infra-stack --yes`. Commit: `docs(openspec): archive the infra stack change`.
