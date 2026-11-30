# Tasks

## 1. `stacks_dir` preference

- [ ] 1.1 Add `Key::StacksDir` (`stacks_dir`, `HOLO_STACKS_DIR`) after `DataDir`, with the `data_dir` path checks moved into a shared helper. Compute the `$HOME/holo` default in `Config::load_from`, return it from `Config::lookup` as `Source::Default`, and add `Config::stacks_dir()`. Add unit tests in `key.rs` and `lib.rs` for: the default from `HOME`, no default without `HOME` or with a relative `HOME` or one with whitespace, file and environment overriding the default, and a relative value refused. Commit: `feat(config): add the stacks_dir preference`.
- [ ] 1.2 Update the end-to-end tests in `crates/holo/tests/cli.rs` that list exported variables or `holo config list` output. Add the `stacks_dir` row to the README preferences table. Verify with `cargo test -p holo`. Same commit as 1.1.

## 2. Empty stacks

- [ ] 2.1 Add `Stack::has_group_dir` and `Stack::is_stack` in `stack.rs`. Use `is_stack` in `holo stack add`. Make `stacks::readable_services` return an empty list for a stack with a group directory and no services. Add unit tests: an empty `app/` is readable, an empty root is not, a broken link in a group is still unreadable, and `stack add` accepts an empty stack and refuses a plain folder. Commit: `feat(stack): count a stack with no services yet`.
- [ ] 2.2 Add an end-to-end test in `crates/holo/tests/dns.rs`: a registered stack with only empty `core/` and `app/` no longer blocks the delete of a stale record of another stack. Same commit as 2.1.
- [ ] 2.3 In the `Up` arm of `holo_docker::run`, before `Deployment::new`, make `holo docker up` log the note that the stack has no services, naming `holo docker down`, and run no `docker` command for a stack with no services and no base `compose.yml`. Add end-to-end tests in `cli.rs`: `up --stack media` on an empty stack runs no `docker`, and `up --all` deploys the other stack and exits with success. A stack with all services disabled still runs `docker compose up`. Commit: `fix(docker): skip up for a stack with no services`.

## 3. `holo stack new`

- [ ] 3.1 Add `StackCommand::New { name }` and `new_stack` in `stacks.rs`. Check the name, read `stacks_dir`, pre-check the registry, create the folders with `create_dir`, register, roll back the folders it created on a failed registration, then log the `done!` line and the `holo docker new … --stack <name>` hint. Add unit tests for the name rule and the rollback after a failed `core/`/`app/` creation and after a failed registration. Commit: `feat(stack): add holo stack new`.
- [ ] 3.2 Add end-to-end tests in `cli.rs` for: a new stack under a temporary `HOME`, then `holo stack ls`, then `holo docker new app web --image … --stack <name>`; an existing path (folder, file and link); a registered name; a directory-name clash; an invalid name; and no `HOME` and no `stacks_dir`. Each failure must leave no folder and no registration behind. Same commit as 3.1.
- [ ] 3.3 Make `holo stack add <dir>` read a bare name (no `/`, not `.` or `..`) as `<stacks_dir>/<dir>`, with the hint to set `stacks_dir` or give `./<dir>` when it has no value. Add a unit test for the argument rule, and end-to-end tests in `cli.rs` for `holo stack add base` from another directory, `holo stack add ./base`, and a bare name without `stacks_dir`. Commit: `feat(stack): find a bare stack name in stacks_dir`.
- [ ] 3.4 Document `holo stack new`, `holo stack add <name>` and `stacks_dir` in the README's "Several stacks" section and its quick-start line, kept short. Update AGENTS.md's `stacks.rs` line to mention `holo stack new`. Commit: `docs(stack): describe holo stack new and stacks_dir`.

## 4. Find a new stack from inside it

- [ ] 4.1 In `Target::resolve`, walk up from the current directory once: the nearest directory that has a service or is a registered stack (canonical paths) wins, then the existing base-`compose.yml` fallback. Change the two `holo stack add <dir>` hints to also name `holo stack new <name>`. Add unit tests for the walk, and end-to-end tests in `cli.rs` for: `holo docker new` in an empty registered stack and in its `app/`, an empty registered stack inside a stack with services, the unchanged error outside every stack, and the new hint text when nothing is registered. Commit: `feat(docker): find a registered stack from inside it`.

## 5. Integration

- [ ] 5.1 Run `openspec validate --all --strict` and `mise run ci`, and fix every finding until both pass.

## Workflow follow-up

- Sync the delta specs into `openspec/specs/`, archive the change (`openspec archive stack-home --yes --skip-specs`), and validate again, all in the same PR before review.
- Open the PR from `feat/16-stack-home` into `main` with `Closes #16`. After CI passes, merge it, cut the release, and run the server check with the release binary:
  - Check `holo stack new` with a unique throwaway name: `holo stack new`, `holo stack ls`, `holo docker ls`/`config --stack`, then `holo stack rm` and remove the folder. Run no `up --all` while it is registered.
  - With the maintainer's go-ahead (it stops every container on the host for a short time), move the server's core stack into the default stacks home under a new name, so there is no `~/holo/holo`. The Compose project changes from `holo` to `base`, and the templates set fixed container names, so the old project must stop first: `holo docker down --stack holo`, `holo stack rm holo`, move `~/stacks/holo` to `~/holo/base`, `holo stack add base`, `holo docker config --stack base`, `holo docker up --stack base`. Then check that every container is healthy, the tunnel is connected, and the public routes answer. Remove the empty `~/stacks` afterwards. The templates bind their data from `/opt`, and no service uses a named volume, so no data moves.
