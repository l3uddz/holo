# Tasks

## 1. Services by address

- [ ] 1.1 Add `address.rs` with `Address::parse` (`name`, `core|app/name`, `<stack>/name`, `<stack>/<group>/name`; anything else fails with the accepted forms) and `address::find`, which searches the named stack or every registered stack in name order and returns one match, fails with the `holo docker ls` hint for none, or lists the full ids when several match. A stack that cannot be opened is skipped with `debug!` and named in the not-found error. Unit-test the parser and each outcome.
- [ ] 1.2 Make the `cli.rs` fixture register its stack `stack` in its config file, so tests find it without `current_dir`. Make `enable`, `disable`, `override` and `access` take an address, and name the service by its full id `<stack>/<group>/<name>` in logs and hints. Drop the `option` field of the override hints. These commands no longer read `--dir`, `--stack` or `--all`, so delete their tests of `--all`. Add end-to-end tests for a plain name in the second of two stacks, an ambiguous name and each address form. `up`, `down`, `config`, `ls` and `new` keep the current selection until tasks 2 and 3. Commit: `feat(docker): find a service by name across registered stacks`.

## 2. Short `holo docker new`

- [ ] 2.1 Change `new` to `[<stack>/]<name> (--image | --template) [--core] [--public <port> | --private <port> | --direct <port>]`: remove the positional group and `--port`, default the group to `app`, put templates in `core`, refuse a 3-part target and a `core/`/`app/` prefix with the `--core` hint, and pick the stack given or the only registered one, without `--dir`, `--stack` or the current folder, else fail with ``choose a stack`` and the registered names. Keep the name checks and the cross-stack uniqueness check.
- [ ] 2.2 Update the next-step hints after `new`, `enable` and `disable` to ``holo docker up <stack>``, and the Caddy hint to the new `new` form. Update the `new` tests and add tests for the stack choice, `--core`, each route option with its port, and the refused targets. Commit: `feat(docker): shorten holo docker new to stack/name and route ports`.

## 3. Stacks through the registry

- [ ] 3.1 Replace `Target` in `target.rs` with `select(config, &names)`: no stack registered fails with the `holo stack new` / `holo stack add` hint, no names returns every registered stack in name order, names return those stacks in the order given without duplicates, and an unknown name fails with the registered names. Give `up`, `down`, `config` and `ls` a positional `stacks: Vec<String>` and remove the global `--dir`, `--stack`/`-s` and `--all`, `Target::hint` and `changes_one_stack`.
- [ ] 3.2 Replace `Stack::locate` with `Stack::open(path)`, and remove `logical_cwd`, `has_services`, the upward search and the base-`compose.yml` fallback. Keep `clean` for `holo stack add`.
- [ ] 3.3 Make `ls` print `<stack>/<group>/<name>` when it lists more than one stack, and `holo update --check` always print `<stack>/<group>/<name>`. Move `dns.rs`, `images.rs`, `access.rs` and `update.rs` to registered stacks. Delete the tests of the removed search, `--dir` and the symlinked `$PWD`, and add tests for stacks as words: none named, one, two in the given order, a duplicate, an unknown name, and nothing registered. Verify with `cargo test`. Commit: `feat(docker): choose stacks by name, never by the current folder`.

## 4. Registering stacks

- [ ] 4.1 Make `holo stack add <target>` take a required stack name in `stacks_dir` or an absolute path, and refuse a relative path with ``give a stack name in stacks_dir or an absolute path, such as /srv/media``.
- [ ] 4.2 Refuse the stack names `core` and `app` in `holo stack new` and `holo stack add`, also when the name comes from the directory. Keep loading a config file that already holds them.
- [ ] 4.3 Change the `NO_STACKS_DIR` error to suggest an absolute path such as `/srv/base`, the hint after `holo stack new` to ``holo docker new <stack>/<service> --image <image>``, and the hint in `upgrade.rs` to ``holo docker up <stack>``. Add tests for a name, an absolute path, a relative path, `.` and both reserved names. Commit: `feat(stack): register stacks by name or absolute path only`.

## 5. Documentation

- [ ] 5.1 Rewrite the README examples, the quick start and the "Several stacks" section with the new forms, and remove every mention of `--dir`, `--stack`, `--all`, `--port` and the positional group. Update the `target.rs`, `stack.rs` and `address.rs` lines in AGENTS.md. Commit: `docs(readme): use stack names and service addresses`.

## 6. Integration

- [ ] 6.1 Run `openspec validate --all --strict` and `mise run ci`, and fix every finding.
- [ ] 6.2 Check that `grep` finds no `--dir`, `--stack`, `--all`, `--port`, `new app `, `new core `, `<stack>:` or relative stack path such as `./base` in `crates/`, `README.md`, `AGENTS.md` and `openspec/specs/`, apart from Compose paths and the tests of refused input.

## Workflow follow-up

- Sync the delta specs into `openspec/specs/` and archive the change in the same PR before review.
- PR from `feat/75-no-current-folder` into `main` with `Closes #75`. After CI passes, merge, release `0.9.0`, and run the server check:
  - `holo update` (expect holo 0.9.0 and no template change).
  - `holo docker ls`, `holo docker config base`, then `holo docker up base`: no container is recreated, all 7 stay healthy, and the routes answer.
  - In a throwaway stack with a unique name: `holo stack new`, `holo docker new <stack>/<name> --image <image> --private <port>`, `holo docker config <stack>`, `holo docker disable <name>`; then `holo stack rm` and remove the folder. No `up` in it.
