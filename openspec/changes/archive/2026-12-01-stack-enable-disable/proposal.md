## Why

A service can be turned off with `holo docker disable <service>`, but a whole stack can't (#31). To keep a stack out of `holo docker up`, the user must disable each service, or unregister the stack with `holo stack rm`. Both lose information. A user without an agent should be able to park a stack, such as `media` during maintenance, and bring it back with one command.

## What Changes

- **New commands.** `holo stack disable <name>` and `holo stack enable <name>`:
  - they create or remove a regular file `.disabled` in the stack root;
  - they run no `docker` command and leave each service's `.disabled` alone;
  - `disable` hints `holo docker down <name>`, and `enable` hints `holo docker up <name>`;
  - each notes when nothing changes;
  - disabling `infra` is allowed, with one warning.
- **`holo docker up` and `config` with no stack names** skip a disabled stack with a note that names `holo stack enable <name>`.
- **`holo docker up <name>`** fails for a disabled stack before any stack runs, and `holo docker access` refuses a service of a disabled stack.
- **`holo docker down` with or without names, `config <name>` and `ls`** run a disabled stack. `config` and `ls` note on stderr that it is disabled. The stdout of `ls` stays the same.
- **`holo stack ls`** prints `enabled` or `disabled`, padded to 9 characters, before each name. This changes its stdout format.
- **No change** for `holo update`, `holo backup`, `holo restore`, DNS records, image cleanup, name checks across stacks, or `holo docker new`. Backup and restore carry the root `.disabled` file with the stack files.

**Non-goals:**
- a `--down` flag on `disable`, or an `enable` that deploys;
- several names per command;
- a flag that makes `up` run a disabled stack;
- state in the config file;
- skipping a disabled stack in backup;
- machine-readable `stack ls`.

**Commands, options, preferences and files:**
- adds `holo stack enable` and `holo stack disable`;
- adds the stack-root `.disabled` file;
- changes the stdout of `holo stack ls`;
- adds no preference.

Existing stacks deploy the same way. A stack root has had no `.disabled` file so far, so no migration note is needed.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-selection`: the enable and disable commands, the stack state, how every-stack commands treat it, and `holo stack ls`.
- `stack-deployment`: the refusal of `up` and `holo docker access` for a disabled stack.
- `service-management`: the stderr note of `holo docker ls`.

## Impact

- `crates/holo-docker`: `stacks.rs` (the commands and `ls`), `stack.rs` (the marker), `target.rs`, `lib.rs` (`each`, `ls`) and `access.rs`.
- The README "Several stacks" section, and the stable list in `AGENTS.md`.
- Tests in `crates/holo/tests/cli.rs` and unit tests.

Delivers #31.

Fable made the design decisions for the maintainer: state in a root marker, state-only commands, `down` still runs a disabled stack, an explicit `up` refuses it, and `infra` may be disabled with a warning.
