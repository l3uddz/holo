## Why

A `holo docker up` or `down` that refuses a Compose project clash (#55) has already changed the stack's generated files:

- it wrote `compose.auto.yml` and `compose.auto.labels.yml`;
- it removed `compose.auto.ingress.yml`.

The command refuses, but the stack folder has changed. A later `docker compose` run by hand then uses files that no deployment used. The project check needs these files, because Compose resolves the project name from them (#106).

## What Changes

- **`up` and `down`** keep the contents of the three generated files before they generate them. When the project check refuses the stack, holo puts each file back. It also removes each file that did not exist before.
- **`holo docker access`** does the same when any check before its deployment fails. It already restores `compose.local.yml` in that case.
- A failure to put the files back is a warning, so the refusal stays the error.
- **`docs/stacks.md`** says that the generated files stay as they were.

**Non-goals:**
- putting back files after a failure later in `up`, such as a failed pull: by then the deployment has begun;
- `holo docker config`, which only generates and validates;
- computing the project name without the generated files.

**Commands, options, preferences and files:** changes `holo docker up`, `down` and `access` on a refusal. It adds no option, preference or file.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `stack-deployment`: adds "Generated files after a refused project".
- `cloudflare-access`: adds "Generated files after a failed check".

## Impact

`crates/holo-docker/src/files.rs`, `deploy.rs` and `access.rs`; `crates/holo/tests/cli.rs` and `access.rs`; `docs/stacks.md`.
