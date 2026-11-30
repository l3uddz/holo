# Proposal

## Why

Creating a stack takes two commands today: `holo docker new … --dir <path>` to make its first service, then `holo stack add <path>` to register it. There is also no default place for stacks, so a user who splits services into stacks such as `edge` and `media` has to choose and remember paths. holo will be used by people without an agent, so creating a stack should be one obvious command. Backup (#17) also needs to know where stacks live.

This change delivers GitHub issue #16.

## What Changes

- New preference `stacks_dir` (`HOLO_STACKS_DIR`): the home folder for new stacks. Its default is `$HOME/holo`, computed from `HOME` when holo loads its config. Without `HOME` it has no default. It must be an absolute path that is not `/` and has no `..`, like `data_dir`. It stays separate from `data_dir`, which holds container data.
- New command `holo stack new <name>`: creates `<stacks_dir>/<name>/` with empty `core/` and `app/` folders, and registers it as `<name>`. It creates `stacks_dir` when it is missing. It never uses an existing path, and it refuses a name or Compose project name that is already registered. The name must be a valid Compose project name: lowercase letters, digits, `-` and `_`, starting with a letter or digit. It then prints the `holo docker new … --stack <name>` command that adds the first service.
- An empty stack counts as a stack: a directory with a `core/` or `app/` folder and no services yet.
  - `holo stack add` accepts such a directory.
  - The DNS ownership check reads it as a stack with no services. It does not treat it as a stack that cannot be read, so other stacks still delete their stale records.
- `holo docker up` on a stack with no service directory and no base `compose.yml` logs a note and runs no `docker` command, instead of failing with Compose's `no service selected`. So `holo docker up --all` keeps working while a new stack is still empty. `down`, `config` and `ls` stay as they are.
- Without `--dir`, `--stack` or `--all`, when the search finds no stack with services, holo uses the registered stack at the current directory or the nearest of its parents. So `holo docker new` works inside a new empty stack.
- The hints that say `holo stack add <dir>` when no stack is registered now also name `holo stack new <name>`.

No generated file changes. No `holo docker` option changes.

### Non-goals

- Moving existing stacks. A registered stack outside `stacks_dir` keeps working, and `stacks_dir` affects only `holo stack new`.
- Git setup of the stacks home.
- `holo stack add <name>` looking up a bare name in `stacks_dir` (the "possibly" item of #16). `holo stack add <path>` covers it. Restore (#17) can register the stacks it restores itself.
- Changing `up` for a stack whose services are all disabled. It still fails as it does today.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: the supported keys gain `stacks_dir` with its `$HOME/holo` default and its validation.
- `stack-selection`: the new `holo stack new` command, the definition of an empty stack, `holo stack add` accepting one, the fallback to a registered stack at the current directory, and the new hints.
- `stack-deployment`: `up` on a stack with no services notes it and runs nothing.
- `direct-dns`: a registered stack with a `core/` or `app/` folder and no services is readable, not a stack that cannot be read.

## Impact

- `crates/holo-config`: `key.rs` (new key), `lib.rs` (the computed default).
- `crates/holo-docker`: `stacks.rs` (`holo stack new`, the empty-stack check in `add` and the DNS registry), `stack.rs` (the empty-stack predicate), `target.rs` (fallback and hints), `deploy.rs` (`up` on an empty stack).
- Tests: unit tests in those modules, and the end-to-end tests in `crates/holo/tests/cli.rs` and `crates/holo/tests/dns.rs`.
- README: the preferences table and the "Several stacks" section.
- Existing stacks deploy the same way. No migration note is needed. The new key has a default but changes nothing until `holo stack new` runs. A stack with services behaves as before.
