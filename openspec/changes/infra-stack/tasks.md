# Tasks

Every commit passes `mise run ci` on its own, because merge commits keep each one in the history of `main`.

## 1. Flat stack layout

Commit: `feat(docker): move services to a flat stack layout`

- [x] 1.1 `stack.rs`:
  - remove `Group`;
  - make services the visible folders in the root that hold `compose.yml`, sorted by `<name>/compose.yml`, with the id `<name>`;
  - skip hidden folders and `lost+found`;
  - make `is_stack` the one test: `.holo-stack`, a base `compose.yml`, or at least one service;
  - make `Stack::open` refuse a root with a `core` or `app` folder that has no `compose.yml` of its own, with the move hint.
- [x] 1.2 `compose.rs`: include `./<name>/compose.yml`, and the `path` list with `compose.local.yml`.
- [x] 1.3 `address.rs`: accept only `<name>` and `<stack>/<name>`, and make `Found::id` `<stack>/<name>`.
- [x] 1.4 `stacks.rs`:
  - `holo stack new` writes `.holo-stack` and no folders, and its rollback removes the marker before the folder;
  - `holo stack add` writes `.holo-stack` once the directory has passed `is_stack`;
  - remove `check_reserved`;
  - `enclosing_stack` refuses a directory with `compose.yml` whose parent is a registered stack (canonical path) or holds `.holo-stack`;
  - the strict reads and `unfinished_services` use the visible folders in the root;
  - the "not a stack" error names `holo stack new`.
- [x] 1.5 `scaffold.rs` and `lib.rs`:
  - `create(stack, name, source)` writes `<name>/compose.yml`;
  - the `--image` header line drops the group;
  - remove `--core`;
  - refuse the service names `core` and `app`;
  - `lib.rs::up` writes `.holo-stack` into a stack that lacks it and has a service or a base `compose.yml`.
- [x] 1.6 Follow the ids in `upgrade.rs`, `overrides.rs`, `access.rs`, `dns.rs` and `deploy.rs`, and in their messages.
- [x] 1.7 Tests:
  - move every unit and end-to-end fixture to the flat layout (`cli.rs`, `access.rs`, `dns.rs`, `images.rs`, `update.rs`);
  - add tests for:
    - the old-layout refusal (`up`, `ls`, `stack add`, and an empty `app/`);
    - a hand-made service named `app`, and `new app` refused;
    - `lost+found` that holo may not enter;
    - the marker from `stack new`, `stack add` and `up`, and none from `up` in an empty directory;
    - `stack add` of a marked empty folder, of a folder that is no stack, of a stack with a base file in `stacks_dir`, and of a service folder;
    - an address with a group;
    - `--core` as an unknown argument;
    - the DNS rules with a marked empty stack.

## 2. The infra stack for new template services

Commit: `feat(docker): create infra template services in the infra stack`

clippy denies dead code, so each piece of `infra.rs` arrives with its first caller. This commit brings `is_infra`, `NAME` and `ensure`.

- [x] 2.0 Add `Template::is_infra()` in `scaffold.rs`, matching each variant without a wildcard. All three return `true`. Add `crates/holo-docker/src/infra.rs` with `NAME` and `ensure`.
- [x] 2.1 Split the creating part of `stacks::new_stack` (checks, folder, marker, registration) from its log lines, and add `infra::ensure`. It logs that it created and registered `infra` for the host-wide services.
- [x] 2.2 Make `holo_docker::run` take `Config` by value, and update `main.rs`.
- [x] 2.3 In `new_service`, for an infra template:
  - choose the stack through `infra.rs`, without `target::unknown`, `ensure_registered` or `only_stack`;
  - refuse an address that names a stack other than `infra`;
  - run the `public_domain`, DNS-label and cross-stack name checks before `infra::ensure`;
  - let `stacks::services_elsewhere` take an optional root to leave out.
- [x] 2.4 Make `only_stack` leave `infra` out of the choice and of the names it lists. Add its error for `infra` as the only stack.
- [x] 2.5 Fixtures that run `new --template` get `HOME` or `stacks_dir`, or a stack registered as `infra`: `cli.rs`, `access.rs`, and `update.rs`'s `probe`. The pinned next-step lines change to `holo docker up infra` here.
- [x] 2.6 End-to-end tests in `cli.rs`:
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

## 3. One service per infra template

Commit: `feat(docker): refuse a second service of an infra template`

- [x] 3.0 Add to `infra.rs` the test of whether a service comes from a known template, through `managed::inspect`, which skips an inspect error with a `debug!` line, and `existing(config, template)`: enabled and disabled services, skipping unreadable stacks with a `debug!` line. Unit tests:
  - a managed file counts, also with an edited body;
  - a file without the header, or with an unknown template name, does not count;
  - a header that cannot be parsed is skipped;
  - a disabled service counts;
  - an unreadable stack is skipped.
- [x] 3.1 Refuse an infra template while `infra::existing` finds a service from it. This is step 2 of the design, after the address check. The error names that service.
- [x] 3.2 End-to-end tests:
  - a second Dockflare is refused, with the existing one enabled and with it disabled;
  - Caddy next to an existing Dockflare is allowed;
  - an app with a header that cannot be parsed does not block the check.

## 4. Order of the infra stack

Commit: `feat(docker): run the infra stack first on up and last on down`

- [x] 4.1 Add an `Order` (`InfraFirst`, `InfraLast`) to `target::select`. It applies only when no stack is named. `up`, `config` and `ls` use `InfraFirst`, and `down` uses `InfraLast`.
- [x] 4.2 Unit tests in `target.rs`. End-to-end tests:
  - `up` and `down` with `apps`, `infra` and `media`;
  - `ls` with `infra/` first;
  - named stacks keep the order given.

## 5. Infra template services outside infra

Commit: `feat(docker): refuse up of infra template services outside infra`

- [x] 5.0 Add `misplaced(stack)` to `infra.rs`: enabled services only, with a unit test that a disabled one does not count.
- [x] 5.1 Add `infra::check(name, stack)` with the error and the move steps. Call it in `lib.rs::up` before `Deployment::new` and before the empty-stack note, and in `access::checks` right after the service is found.
- [x] 5.2 In `lib.rs`, make `holo docker config` log the same facts as a warning before it validates. `down` does not check.
- [x] 5.3 End-to-end tests:
  - `up base` is refused with no `docker` command, not even `docker context inspect`;
  - a bare `up` deploys `infra`, then fails at `base`;
  - a disabled template service deploys;
  - an edited template file is refused;
  - a header that cannot be parsed does not refuse;
  - `config` warns and validates;
  - `down` works;
  - `access` fails before any request to the fake Cloudflare API.

## 6. Template comments and next steps

Commit: `feat(docker): name the infra stack in the template comments`

- [x] 6.1 Change the comments of `dockflare.yml`, `caddy.yml` and `autoheal.yml` as the design lists, and say once in each that holo keeps it in the infra stack.
- [x] 6.2 Raise the versions to Dockflare 7, Caddy 5 and autoheal 4. Pin the new hashes in `template_versions_match_their_text`, and the `version=` values in the end-to-end tests.
- [x] 6.3 Change Caddy's next step 5 to `holo docker new <stack>/<name> --image <image> --direct <port>`, and its test. Done in commit 2, where the templates move to `infra`, so the step never names `infra/<name>`.
- [x] 6.4 Check that the resolved Compose configuration of each template is unchanged, apart from the managed header line. Checked from the diff instead of `docker compose config`: every changed line of the three templates is a comment, which Compose ignores.

## 7. Documentation

Commit: `docs(readme): describe the flat layout and the infra stack`

- [x] 7.1 README:
  - the flat layout and the `.holo-stack` marker;
  - every place that names `core/`, `app/` or a group, such as the adopt steps and the DNS caveats; drop the caveat about two groups;
  - the address forms;
  - `holo docker new` without `--core`;
  - the infra stack and which templates are infra templates;
  - the order on `up` and `down`;
  - the default stack of `new`;
  - `update --check` ids;
  - the migration note from the design, with the dangling-volume caution.

  Keep it short, because the docs move to a wiki later.
- [x] 7.2 AGENTS.md:
  - the layout of `address.rs` and the new `infra.rs`;
  - the Compatibility section, which pins the flat layout, the marker and the include order in place of `core/*` and `app/*`;
  - the rule that a new template must choose `is_infra`.

## 8. Specs and checks

- [ ] 8.1 Bring the delta specs in line with any wording the code ended up with. Run `openspec validate --all --strict`.
- [ ] 8.2 Run `mise run ci`.
- [ ] 8.3 Archive the change with `openspec archive infra-stack --yes`. Commit: `docs(openspec): archive the infra stack change`.
