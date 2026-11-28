# Proposal

## Why

A service's `compose.yml` can come from a shared source: a template from `holo docker new`, a community template later, or a stack repository that several hosts deploy. Today the only way to change such a service on one host is to edit that shared file. Users need a place for host-specific changes, such as other labels or an extra volume, that leaves the shared file untouched. The planned ingress work (#4) also needs this place, to turn off a service's route on one host.

This change delivers GitHub issue #3.

## What Changes

- holo includes a per-service local override file, `<group>/<name>/compose.local.yml`, after the service's `compose.yml` when that file exists. Compose merges the two files with its normal rules, so the override can also use Compose's `!reset` and `!override` tags, for example `labels: !reset {}`.
- `compose.auto.yml` lists such a service as one include entry with both files: `- path: [./<group>/<name>/compose.yml, ./<group>/<name>/compose.local.yml]`, written in block form. A service without a local override keeps its include line exactly as today.
- The debug log of each include shows when holo includes a local override.
- The template that `holo docker new` writes gets one more comment line that points to `compose.local.yml` for changes on one host.
- The README describes the file and suggests keeping it out of version control when the stack is shared between hosts.

No command, option, or preference is added or removed. The only generated file that changes is `compose.auto.yml`, and only for services that have a local override.

## Non-goals

- A local override for the stack-root `compose.yml`. Users can already add settings there, and it is not shared through templates.
- Loading `compose.override.yml`. Compose ignores that name under `include` today, and existing stacks may hold such files that they do not expect to be loaded.
- Any check of what the override contains. Compose validates the merged result, and `holo docker config` shows its errors.
- Ingress, labels, or networks for the override. Those come with #4.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `compose-generation`: the generated `compose.auto.yml` includes a service's `compose.local.yml` after its `compose.yml` when that file exists.
- `service-management`: the template guidance names `compose.local.yml` as the place for changes on one host.

## Impact

- Code: `crates/holo-docker` (stack layout, the generated Compose file, the template, and the include log line).
- Tests: unit tests for the generated file and the template, and end-to-end tests in `crates/holo/tests/cli.rs`.
- Docs: README (stack layout, generated files, and adding a service), AGENTS.md (the stable layout list).
- Compatibility: a stack without any `compose.local.yml` deploys the same way, and the project name, the Compose invocation, and the include order do not change. A stack that already keeps a file of that name in a service directory, for example for local development, starts to load it on the next `holo docker` command. The README gets a migration note: before upgrading, rename or remove any `compose.local.yml` in a service directory that is not meant for holo. holo did not use the name before, but it is a common name, so this cannot be ruled out.
