# Proposal

## Why

holo commands depend on the folder they run in. `holo docker` commands search upwards for a stack, `holo stack add` registers the current folder, and `--dir` and relative paths resolve from it. So the same command does different things in different folders. Adding a service also takes a long command that nobody remembers: `holo docker new app plex --image … --public --port 32400 --stack media`. The maintainer wants holo to depend only on the user who runs it (their config, their registered stacks and `stacks_dir`), and adding a service to be short.

This change delivers GitHub issue #75. #83 (the infra stack for host-wide controllers) follows it.

## What Changes

- **No current folder.** holo no longer searches for a stack from the current folder, and `--dir`, `--stack`/`-s` and `--all` are removed. Every stack is used through the registry.
- **Stacks as words.** `holo docker up|down|config|ls [<stack>…]` act on the named registered stacks, or on every registered stack, in name order, when none is named.
- **Services by name.** `enable`, `disable`, `override` and `access` take a service as `<name>`, `<group>/<name>`, `<stack>/<name>` or `<stack>/<group>/<name>`. holo finds it in whichever registered stack has it. Service names are unique across stacks, so a plain name is enough. When several stacks or groups have it, holo lists the full ids.
- **Short `new`.** `holo docker new [<stack>/]<name> (--image <image> | --template <template>) [--core] [--public <port> | --private <port> | --direct <port>]`.
  - The group is `app` by default. `--core` picks `core`, and a template always goes to `core`.
  - The port goes with the route option. `--port` and the positional group are removed.
  - The stack is needed only when more than one stack is registered.
  - Example: `holo stack new media`, then `holo docker new media/plex --image lscr.io/linuxserver/plex --public 32400`.
- **Ids.** `holo docker ls` prints `<stack>/<group>/<name>` when it lists more than one stack, and `holo update --check` always does, instead of `<stack>:<group>/<name>`, so a line can be pasted into another command.
- **`holo stack add <name-or-path>`.** The argument is required. It is either a stack name in `stacks_dir` or an absolute path. A relative path is refused.
- **Reserved stack names.** `holo stack new` and `holo stack add` refuse the names `core` and `app`, so that `core/x` and `app/x` always mean a group.
- **Hints.** Every hint holo prints uses the new forms, such as `holo docker up media` and `holo docker new media/<service> --image <image>`.

holo has no users yet, so none of this is marked as breaking. The README describes only the new forms.

### Non-goals

- The infra stack, and where templates go across stacks (#83).
- Moving existing stacks. A registered stack keeps working wherever it lives.
- Shortcuts outside `holo docker`, such as a top-level `holo new`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-selection`: selection only through the registry and stack names given as words. The current-folder search, `--dir`, `--stack` and `--all` are removed. `stack add` takes a name or an absolute path, and `core` and `app` are reserved.
- `service-management`: service addressing across stacks, the new `holo docker new` form, `ls` ids, and the `override` hints.
- `direct-dns`: the shared-name requirement now covers only registered links, because every stack that runs is registered.
- `updates`: the `holo update --check` ids.
- `stack-deployment`, `direct-dns`, `service-ingress`, `updates` and `cli`: scenarios and hints that used the removed options or the old `new` form, and scenarios that now name their stack, because a command without a stack acts on every stack.

## Impact

- `crates/holo-docker`:
  - `lib.rs` (the command line and dispatch), `target.rs` (selection), `stack.rs` (the current-folder search and `logical_cwd` go away), `stacks.rs` (`add`, reserved names, the `new` hint);
  - a new module, `address.rs`, that resolves a service address across registered stacks;
  - `scaffold.rs` (group and route options), `overrides.rs` and `access.rs` (they receive a resolved service), and the hints in `upgrade.rs`, `dns_plan.rs` and `deploy.rs`.
- Tests: the end-to-end fixtures register their stack instead of running inside it. Every test that used `--dir`, `--stack`, `--all`, the current folder or the old `new` form is updated.
- README and AGENTS.md: every example uses the new forms.
- Existing stacks deploy the same way. Compose still runs from the stack root with the same files, so project names don't change. Only the way the user names stacks and services on the command line changes.
