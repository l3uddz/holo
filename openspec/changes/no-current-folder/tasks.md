# Tasks

Each numbered group is one commit, and each commit must pass `mise run ci` on its own.

## 1. Registered test fixtures

- [x] 1.1 Make the fixtures of `cli.rs`, `dns.rs`, `images.rs`, `access.rs` and `update.rs` register their stacks by absolute path in their config files, while the tests still run inside the stack (`current_dir` stays). Update what that changes: the expected `holo stack ls` output, the `stack add .` tests, the "no stacks are registered" tests and the `config.toml` assertions. No code change. Verify with `cargo test`. Commit: `test(docker): register the stacks of the test fixtures`.

## 2. Services by address

- [x] 2.1 Add `address.rs` with `Address::parse` (`name`, `core|app/name`, `<stack>/name`, `<stack>/<group>/name`; anything else fails with the accepted forms) and `address::find`. It searches the named stack (an unknown name fails with the registered names) or every registered stack in name order, and returns one match, fails with the `holo docker ls` hint for none, or lists the full ids when several match. A stack whose directory is missing, is no stack, or cannot be read is skipped with `debug!` and named in the not-found error. Replace `Stack::find` with `Stack::matching(name, group) -> Vec<Service>`. Unit-test the parser and each outcome.
- [x] 2.2 Make `enable`, `disable`, `override` and `access` take an address. `override` and `access` resolve it after their own argument checks and receive the resolved stack name, `Stack` and `Service`. Logs and hints name the service by its full id `<stack>/<group>/<name>`. In `overrides.rs`, drop the `option` field and name the stack in the `up` and `config` hints; in `access.rs`, name the stack in the `up` hint. These commands no longer read `--dir`, `--stack` or `--all`, so delete their tests of `--all`, and remove `Target::hint`, `option` and `shell_word` with their test. Add end-to-end tests for a plain name in the second of two stacks, an ambiguous name, an unknown stack, a service behind a missing stack and each address form. `up`, `down`, `config`, `ls` and `new` keep the current selection until groups 3 and 5. Commit: `feat(docker): find a service by name across registered stacks`.

## 3. Short `holo docker new`

- [x] 3.1 Change `new` to `[<stack>/]<name> (--image | --template) [--core] [--public <port> | --private <port> | --direct <port>]`: remove the positional group and `--port`, default the group to `app`, put templates in `core`, refuse a 3-part target and a `core/`/`app/` prefix with the `--core` hint, and pick the stack given or the only registered one, without `--dir`, `--stack` or the current folder, else fail with ``choose a stack`` and the registered names. Keep the name checks and the cross-stack uniqueness check. Remove `single` and `changes_one_stack`.
- [x] 3.2 Name the stack in the next steps after `new` with the Dockflare and Caddy templates and after `enable` and `disable` (``holo docker up <stack>``), make the autoheal step ``holo docker up``, and change the Caddy hint for services and the hint after `holo stack new` (``holo docker new <stack>/<service> --image <image>``) to the new `new` form. Move the `new` calls in `access.rs` and `update.rs` off `--dir`. Update the `new` tests and add tests for the stack choice, `--core`, each route option with its port, and the refused targets. Commit: `feat(docker): shorten holo docker new to stack/name and route ports`.

## 4. Registering stacks

- [x] 4.1 Make `holo stack add <target>` take a required stack name in `stacks_dir` or an absolute path, and refuse a relative path with ``give a stack name in stacks_dir or an absolute path, such as /srv/media``. `add_target` no longer calls `logical_cwd`. Move every bare `holo stack add` in the tests to a name or an absolute path.
- [x] 4.2 Refuse the stack names `core` and `app` in `holo stack new` and `holo stack add`, also when the name comes from the directory. Keep loading a config file that already holds them.
- [x] 4.3 Make `NO_STACKS_DIR` suggest an absolute path such as `/srv/base`. Add tests for a name, an absolute path, a relative path, `.` and both reserved names. Commit: `feat(stack): register stacks by name or absolute path only`.

## 5. Stacks through the registry

- [ ] 5.1 Replace `Target` in `target.rs` with `select(config, &names)`: no stack registered fails with the `holo stack new <name>` / `holo stack add <name>` hint, no names returns every registered stack in name order, names return those stacks in the order given without duplicates, and an unknown name fails with the registered names. Give `up`, `down`, `config` and `ls` a positional `stacks: Vec<String>` and remove the global `--dir`, `--stack`/`-s` and `--all`.
- [ ] 5.2 Replace `Stack::locate` with `Stack::open(path)`, and remove `logical_cwd`, `has_services`, the upward search and the base-`compose.yml` fallback. Fix the `Stack::name` doc.
- [ ] 5.3 Name the stack in the remaining hints: the note of `up` on a stack without services (``holo docker down <stack>``), `upgrade.rs` (``holo docker up <stack>``), `dns_plan.rs` (``holo docker up <stack>``) and `deploy.rs` (``holo docker config <stack>``). Make `ls` print `<stack>/<group>/<name>` when it lists more than one stack, and `holo update --check` always print `<stack>/<group>/<name>`.
- [ ] 5.4 Run the fixtures from an unrelated empty folder instead of the stack. Delete the tests of the removed search, `--dir` and the symlinked `$PWD`, and add tests for stacks as words: none named, one, two in the given order, a duplicate, an unknown name, and nothing registered. Commit: `feat(docker): choose stacks by name, never by the current folder`.

## 6. Documentation

- [ ] 6.1 Rewrite the README examples, the quick start and the "Several stacks" section with the new forms, and remove every mention of `--dir`, `--stack`, `--all`, `--port` and the positional group. Update the `target.rs`, `stack.rs` and `address.rs` lines in AGENTS.md. Commit: `docs(readme): use stack names and service addresses`.

## 7. Integration

- [ ] 7.1 Run `openspec validate --all --strict` and `mise run ci`, and fix every finding.
- [ ] 7.2 Check that `grep` finds no `--dir`, `--stack`, `--all`, `--port`, `new app `, `new core `, `<stack>:` or relative stack path such as `./base` in `crates/`, `README.md`, `AGENTS.md` and `openspec/specs/`, apart from Compose paths and the tests of refused input. Check that every hint that runs `holo docker up`, `down` or `config` about one stack names it.

## Workflow follow-up

- Sync the delta specs into `openspec/specs/` and archive the change in the same PR before review.
- PR from `feat/75-no-current-folder` into `main` with `Closes #75`. After CI passes, merge, release `0.9.0`, and run the server check:
  - `holo update` (expect holo 0.9.0 and no template change).
  - `holo docker ls`, `holo docker config base`, then `holo docker up base`: no container is recreated, all 7 stay healthy, and the routes answer.
  - In a throwaway stack with a unique name: `holo stack new`, `holo docker new <stack>/<name> --image <image> --private <port>`, `holo docker config <stack>`, `holo docker disable <name>`; then `holo stack rm` and remove the folder. No `up` in it.
