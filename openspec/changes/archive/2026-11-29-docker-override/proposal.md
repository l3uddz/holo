# Proposal

## Why

A user changes a service on one host through its `compose.local.yml`, which holo merges over the service's `compose.yml`. Today the user must know the file's path and Compose's merge syntax, write the `services:` skeleton by hand, and find a mistake only at the next `holo docker up`. Templates now rely on overrides, for example to turn on Dockflare's own UI route (#29). So a user without an agent needs one command that applies a common override, or opens the file in an editor and checks it. This change delivers issue #28.

## What Changes

- New command `holo docker override <service>`, where `<service>` is a name or a `group/name` id, as for `enable` and `disable`. It selects one stack with `--stack` or `--dir` and refuses `--all`.
- **Editor form.** Without flags, holo opens `<group>/<name>/compose.local.yml` in `$VISUAL`, else `$EDITOR`, else `vi`.
  - If the file is missing, holo first creates it with a commented skeleton.
  - If the user leaves that skeleton unchanged, holo removes it again.
  - After the editor exits, holo validates the stack as `holo docker config` does. It keeps the user's edit even when validation fails, and says how to fix it.
- **Flag form.** These flags edit the file without an editor. Each may be given more than once:
  - `--label KEY=VALUE` and `--unset-label KEY` set or remove a label;
  - `--env KEY=VALUE` and `--unset-env KEY` set or remove an environment variable.

  holo creates the file if it is missing, and keeps every other line of it, comments included. It refuses a file it can't edit line by line, such as labels in list form, `!reset`, or inherited `<<:` entries, and points to the editor form. Then it validates the stack. If validation fails, holo puts the file back as it was, or removes the file it created, then checks the stack again, so the generated `compose.auto*.yml` match the file and the error says whether the change caused the failure.
- **Unset scope.** `--unset-label` and `--unset-env` remove only the entry in `compose.local.yml`. A label or variable that the service's `compose.yml` sets stays.
- **Values.** holo never logs a value, and never echoes a malformed flag argument. Log lines name only the keys. Compose's own errors pass through, as in `holo docker config`.
- **Hints** name the service by its `group/name` id, with the user's `--stack` or `--dir`, so they can be copied.
- **Docs.** The README documents the command next to the local overrides. The `service-management` spec gains the command.
- No new `holo config` preference, no new `HOLO_*` variable, and no new generated file. `compose.auto.yml` changes only as today: an include gains or loses `compose.local.yml` when the file appears or disappears.

## Non-goals

- Other settings, such as `--image`, ports or volumes. The editor form covers them.
- Flags that reach other Compose services of a service directory, such as `<name>-cloudflared` in the Dockflare template. The flags write under the service whose name the directory has. The editor form covers the others.
- Running `holo docker up` after an edit. holo prints the hint instead, as other commands do.
- Locking against two holo commands that write the same file at once (#23).
- Secrets. A value in `compose.local.yml` is plain text. The README says to store a secret with `holo env set` and reference it as `${NAME}`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `service-management`: the new `holo docker override` command, and service names on the command line now cover it too.
- `stack-selection`: `override` joins the single-stack commands that reject `--all`.
- `compose-generation`: the guarantee that holo never writes `compose.local.yml` now covers generation and deployment, and names `override` as the one command that writes it.

## Impact

- `crates/holo-docker`: the new subcommand in `lib.rs`, a module for the command, and a module that edits the `labels` and `environment` maps line by line. The safe file replacement in `managed.rs` becomes shared, so an override keeps its owner, group, mode and ACL.
- `crates/holo/tests/cli.rs`: end-to-end tests with a fake editor script and the fake `docker`.
- `README.md`: the command, the unset scope, and the secrets advice.
- No new dependency.
- Existing stacks deploy the same way. holo changes a `compose.local.yml` only when the user runs this command, so no migration note is needed.
