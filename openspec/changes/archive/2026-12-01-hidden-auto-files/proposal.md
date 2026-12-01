# Proposal

## Why

The files holo generates for Compose sit next to service folders and clutter
ordinary directory listings. A leading dot hides these files from the default
view. This change delivers [GitHub issue #139](https://github.com/l3uddz/holo/issues/139).

## What Changes

- Generate `.compose.auto.yml`, `.compose.auto.labels.yml` and
  `.compose.auto.ingress.yml` in the stack root.
- Remove regular files at the three former paths when generating a stack.
  Restore them if a deployment check puts the generated files back.
- Keep both sets of generated names out of the config backup.
- Document the automatic migration in the upgrade notes.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `backup` covers both forms of the generated file names.
- `cloudflare-access` covers the generated files restored after a failed check.
- `compose-generation` specifies the hidden names and migration.
- `service-ingress` uses the hidden name for the ingress file.
- `service-management` uses the hidden names in its route and edit checks.
- `stack-deployment` uses the hidden names and covers rollback of old files.

## Impact

Existing stacks use the same Compose project name and file order. Compose
still runs from the stack root. The command set, flags and preferences stay
the same. The change is limited to the generated files and their migration.
