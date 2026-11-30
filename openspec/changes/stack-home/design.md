# Design

## Context

See proposal.md for the motivation. The current code has these limits:

- Every default in `holo-config` is a `&'static str` from `Key::default_value`. `stacks_dir` needs a default from `HOME`.
- `holo stack add` refuses a directory with no service and no base `compose.yml`.
- The DNS registry check (`stacks::registry`, `stacks::unfinished_services`) reads such a directory as "cannot be read". This guards against an empty mount point. But a new, empty stack would then stop every other stack from deleting its stale records.
- `holo docker up` on a stack with no services fails, because `docker compose up -d` says `no service selected`. A dry run with Compose v5.8.1 confirmed this. `pull` and `down` succeed on such a project. A debug build of holo ran `holo docker config` and `ls` on a scratch stack with empty `core/` and `app/`, and both succeeded, so only `up` needs a change.
- The search from the current directory needs a service. It does not find a new, empty stack, and it would find an enclosing stack with services instead.
- Compose takes the project name from the directory name and normalizes it (lowercase, only `a-z`, `0-9`, `-`, `_`).

## Goals / Non-Goals

**Goals:**

- `holo stack new <name>` is the one command that creates a stack. After it, `holo docker new … --stack <name>` works, and so do `holo docker new` inside the stack and `holo docker up --all`.
- One definition of an empty stack, used by `holo stack add` and the DNS check.

**Non-Goals:**

- Any change to stacks that have services, or to `down`, `config` and `ls`.

## Decisions

### `stacks_dir` key with a computed default (holo-config)

Add `Key::StacksDir` (name `stacks_dir`, variable `HOLO_STACKS_DIR`) after `DataDir` in `Key::ALL`. It uses the same path checks as `data_dir`, through a shared helper in `key.rs`. `Key::default_value` stays static and returns `None` for it. `Config::load_from` reads `HOME` through its `env` function. When `HOME` is set, it builds `<HOME>/holo` and stores it as the computed default only when `Key::StacksDir.validate` accepts it. `Config::lookup` returns that default as `Source::Default` after the override and the file. So `holo config list`, `get`, `unset` and `exports` all see it, with no other change. A missing `HOME`, or one that fails the checks (relative, or with whitespace), means no default. It never fails `Config::load`.

A `Config::stacks_dir() -> Option<PathBuf>` accessor serves `holo stack new`.

*Alternative:* store `~/holo` as the default text and expand `~` where it is used. This was rejected. `holo config get`, the exported `HOLO_STACKS_DIR` and the validation would all see a path that is not absolute.

### One "empty stack" predicate (holo-docker `stack.rs`)

`Stack::has_group_dir()` is true when `core/` or `app/` exists and is a directory, following links. `Stack::is_stack()` means a service, a base `compose.yml`, or a group directory. These use it:

- `holo stack add` uses `is_stack()` in place of its own check.
- `stacks::readable_services` returns `Some(vec![])` for a stack with a group directory and no services. `stacks::strict_services` and `stacks::unfinished_services` build on it, so the DNS check of this stack and of other stacks changes in one place.
- `Deployment::up` skips a stack with no services and no base file. See the next section.

An empty mount point at the stack root has no group directory, so that guard holds. A mount point at `core/` or `app/` that is down now reads as "no services". This is accepted: holo's own layout never mounts a group directory. See Risks.

### `up` on a stack with no services (holo-docker `deploy.rs`)

`Deployment::new` runs the Docker socket GID check (`docker context inspect`), so the skip goes before it, in the `Up` arm of `holo_docker::run` in `lib.rs`. When `services()` is empty and there is no base file, it logs `note!("the stack has no services, so nothing starts; `holo docker down` stops the containers of removed services")` and goes on to the next stack. Nothing is generated and no `docker` command runs. A stack whose services are all disabled still has services, so it still runs `up` and fails as it does today. That case is out of scope.

### `holo stack new` (holo-docker `stacks.rs`)

Add `StackCommand::New { name }`. `new_stack(config, name)` stays below the complexity limit by splitting into small steps:

1. Check the name: `[a-z0-9][a-z0-9_-]*`. A Compose-valid name also passes `holo-config`'s registration rule.
2. Read `config.stacks_dir()`. When it is `None`, fail with ``stacks_dir has no value (HOME is not set); set it with `holo config set stacks_dir <dir>` ``.
3. Pre-check against the loaded registry: name taken, or directory name taken. This gives the same messages as `add_stack` before anything is created. `add_stack` checks again under the lock.
4. `fs::create_dir_all(stacks_dir)`, then `fs::create_dir(stacks_dir/name)`. `create_dir` fails when anything exists at that path, including a link, so holo never takes over an existing path. An `AlreadyExists` error gets the hint about `holo stack add`.
5. Create `core/` and `app/` with `fs::create_dir`.
6. `config.add_stack(name, path)`. When step 5 or step 6 fails, for example because another `holo stack add` won a race, remove the folders that step 4 and step 5 created (`remove_dir` on the empty folders, never `remove_dir_all`) and return the error. A `stacks_dir` that step 4 created stays: it is the user's home for stacks.
7. `done!("created stack `{name}` at {path}")`, then `note!("add a service with `holo docker new app <service> --image <image> --stack {name}`")`.

Folders get the process umask, as `holo docker new` gives them today.

### `holo stack add` with a bare name (holo-docker `stacks.rs`)

A small function turns the `dir` argument into a path. An argument that has no `/` and is not `.` or `..` is a stack name: `<stacks_dir>/<dir>`. When `stacks_dir` has no value, it fails with the same hint as `holo stack new`, plus "or give a path such as `./<dir>`". Any other argument is joined to the logical current directory, as today. The rest of `add` does not change, and the default name is still the directory name.

*Alternative:* try `./<dir>` first and fall back to `stacks_dir` when it is missing. This was rejected, because the same command would then register different stacks depending on the current directory.

### Registered stacks in the search (holo-docker `target.rs`)

The search walks up from `cwd` once. At each directory it first checks for a service (as today), then whether the directory, after `canonicalize`, equals the canonical path of a registered stack. The nearest hit wins. A registered hit becomes `Selected::Registered { name, path }`, so it opens and is named like `--stack <name>`. When nothing matches, the current fallback to a `cwd` with a base `compose.yml` and the current error stay.

*Alternative:* try registered stacks only after the search fails. This was rejected: a new empty stack inside a folder that is itself a stack with services (for example a `stacks_dir` that is a stack root) would lose to the outer stack, and `holo docker new` would write into the wrong stack.

This changes no existing setup. A registered stack with services is found at the same directory either way, and `holo stack add` refused stacks without services or a base file until now. The walk lives in `target.rs`, because `Stack::locate` does not know the registry. `target.rs` calls a small `stack.rs` helper that checks one directory for services.

### Hints (holo-docker `target.rs`)

`all_registered` and `registered_hint` name both commands: `create one with `holo stack new <name>` or register one with `holo stack add <dir>``.

### Secrets

No secret is involved. The new log lines name only the stack name and its path.

## Risks / Trade-offs

- [The own-stack side of the DNS check changes too. A stack whose service directories were all removed, with `core/` or `app/` left, now deletes the records with its marker for those services on `up` or `down`. Before, it deleted none.] → This is the rule for any stack with services, so it is intended. The guard for an empty stack root stays.

- [A `core/` or `app/` mount point that is down now reads as an empty stack, so another stack's `up` may delete a record that this stack's service needs.] → holo never mounts a group directory, and the review scope covers the host's own stacks and tools only. When the mount comes back, `holo docker up` of that stack creates the record again.
- [The fallback compares canonical paths, so a registered link and its target are the same stack.] → This matches how `registry` already compares stacks.
- [`HOLO_STACKS_DIR` now reaches every `docker` and plugin run.] → It is a `HOLO_*` variable, which holo may always add. The end-to-end test that lists the exported variables is updated.

## Migration Plan

None. Existing stacks and configs work unchanged. The default changes nothing until `holo stack new` runs. On a host that keeps its stacks elsewhere, run `holo config set stacks_dir <dir>` once.
