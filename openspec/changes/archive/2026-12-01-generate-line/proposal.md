## Why

`holo docker up` and `down` write the generated Compose files first, then log `✓ generated compose.auto.yml for network <network> with <n> service(s)` (#116). Two cases mislead:

- **A refused `up` or `down`:** when the project folder check refuses the stack, holo puts the files back (#106). The log still said it generated them, just before the error. The server check of 0.14.1 found this.
- **`down`:** every `down` logged the line, a disabled stack's `down` too. `down` needs the files only so that Compose finds the stack's containers, so the line read as if holo were preparing a deployment. The server check of 0.12.0 found this.

## What Changes

- **`up`** logs the generate line once the project check passes, or when holo skips the host checks. A refused `up` logs only the refusal.
- **`down`** logs the line at debug level only.
- **`holo docker access`** resolves the configuration before its checks without the line. The `up` it runs logs it as usual.
- **`config`** keeps the line.
- **`docs/deploy.md`** says when holo logs the line.

**Non-goals:**
- other wording of the line;
- any change to which files holo writes.

**Commands, options, preferences and files:** changes the log of `holo docker up`, `down` and `access`. It adds no option, preference or file.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `stack-deployment`: adds "Generate line".

## Impact

`crates/holo-docker/src/deploy.rs`, `crates/holo/tests/cli.rs`, `docs/deploy.md`.
