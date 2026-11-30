# Tasks

## 1. Infra templates

Commit: `feat(docker): mark dockflare, caddy and autoheal as infra templates`

- [ ] 1.1 Add `Template::is_infra()` in `scaffold.rs`, matching each variant without a wildcard. All three return `true`.
- [ ] 1.2 Add `crates/holo-docker/src/infra.rs` with:
  - `NAME`;
  - the test of whether a service comes from a known template, through `managed::inspect`;
  - `existing(config, template)`: enabled and disabled services, skipping unreadable stacks with a `debug!` line;
  - `misplaced(stack)`: enabled services only.
- [ ] 1.3 Unit tests:
  - a managed file, also with an edited body, counts;
  - a file without the header or with an unknown template name does not;
  - a disabled service counts for `existing` but not for `misplaced`;
  - an unreadable stack is skipped.

## 2. The infra stack for new template services

Commit: `feat(docker): create infra template services in the infra stack`

- [ ] 2.1 Split the creation part of `stacks::new_stack` (checks, folders, registration) from its log lines, and add `infra::ensure`. It logs that it created and registered `infra` for the host-wide services.
- [ ] 2.2 Make `holo_docker::run` take `Config` by value, and update `main.rs`.
- [ ] 2.3 In `new_service`, for an infra template:
  - refuse an address that names a stack other than `infra`;
  - run the `public_domain`, DNS label and cross-stack name checks before `infra::ensure`;
  - let `stacks::services_elsewhere` take an optional root to leave out.
- [ ] 2.4 Make `only_stack` leave `infra` out. Add its error for `infra` as the only stack, which names `holo stack new <name>` and `holo docker new infra/<name>`.
- [ ] 2.5 End-to-end tests in `crates/holo/tests/cli.rs`:
  - the stack is made on demand;
  - the folder already exists;
  - a failed check creates no stack;
  - `infra` is registered elsewhere;
  - `media/caddy --template caddy` is refused;
  - `infra/caddy` is accepted;
  - `--image` leaves `infra` out;
  - `infra` is the only stack;
  - `infra/tool --image` is accepted.
  Update the existing template tests, which now find their service in `infra`.

## 3. One service per infra template

Commit: `feat(docker): refuse a second service of an infra template`

- [ ] 3.1 Before the other checks, refuse an infra template while `infra::existing` finds a service from it. The error names that service.
- [ ] 3.2 End-to-end tests:
  - a second Dockflare is refused, with the existing one enabled and with it disabled;
  - Caddy next to an existing Dockflare is allowed.

## 4. Order of the infra stack

Commit: `feat(docker): run the infra stack first on up and last on down`

- [ ] 4.1 Add an `Order` (`InfraFirst`, `InfraLast`) to `target::select`. It applies only when no stack is named. `up`, `config` and `ls` use `InfraFirst`, and `down` uses `InfraLast`.
- [ ] 4.2 Unit tests in `target.rs`, and end-to-end tests that cover `up` and `down` with `apps`, `infra` and `media`, `ls` with `infra/` first, and named stacks kept in the order given.

## 5. Infra template services outside infra

Commit: `feat(docker): refuse up of infra template services outside infra`

- [ ] 5.1 Add `infra::check(name, stack)` with the error and the move steps. Call it first in `Deployment::up`, and in `access::checks` right after the service is found.
- [ ] 5.2 Make `holo docker config` log the same facts as a warning before it validates. `down` does not check.
- [ ] 5.3 Move the template services of the existing end-to-end fixtures (`cli.rs`, `access.rs`, `dns.rs`, `images.rs`) into a stack registered as `infra`, so that they keep testing what they tested.
- [ ] 5.4 End-to-end tests:
  - `up base` is refused with no `docker` command;
  - a bare `up` deploys `infra`, then fails at `base`;
  - a disabled template service deploys;
  - an edited template file is refused;
  - `config` warns and validates;
  - `down` works;
  - `access` fails before any request to the fake Cloudflare API.

## 6. Template comments and next steps

Commit: `docs(docker): name the infra stack in the template comments`

- [ ] 6.1 Change the comments of `dockflare.yml`, `caddy.yml` and `autoheal.yml` as the design lists, and say once in each that holo keeps it in the infra stack.
- [ ] 6.2 Raise the versions to Dockflare 7, Caddy 5 and autoheal 4, and pin the new hashes in `template_versions_match_their_text`.
- [ ] 6.3 Change Caddy's next step 5 to `holo docker new <stack>/<name> --image <image> --direct <port>`. Update the next-steps tests so that they expect `holo docker up infra`.
- [ ] 6.4 Check that the resolved Compose configuration of each template is unchanged, apart from the managed header line. Use `docker compose config` in a temporary stack.

## 7. Documentation

Commit: `docs(readme): describe the infra stack and moving services into it`

- [ ] 7.1 README:
  - the infra stack and which templates are infra templates;
  - the order on `up` and `down`;
  - the default stack of `new`;
  - the migration note from the design, with the dangling Redis volume.
  Keep it short, because the docs move to a wiki later.
- [ ] 7.2 AGENTS.md: add `infra.rs` to the layout, and add the rule that a new template must choose `is_infra`.

## 8. Specs and checks

- [ ] 8.1 Bring the delta specs in line with any wording the code ended up with. Run `openspec validate --all --strict`.
- [ ] 8.2 Run `mise run ci`.
- [ ] 8.3 Archive the change with `openspec archive infra-stack --yes`. Commit: `docs(openspec): archive the infra stack change`.
