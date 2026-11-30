# Proposal

## Why

Since #59, `holo docker up` shows each step with an icon, and Docker's output appears indented under the step that ran it. Pulling reads well, but two steps can be left open (#64):

- `→ ensuring bind-mount paths under <data_dir> exist` has no line after it when every path exists. A directory that holo creates gets its own top-level `→ creating <path>` line.
- `→ removing images the stack replaced` has no line after it when nothing is removed. A removed image appears as a top-level `✓ removed image <ID>` line.

Both read like steps that never finished, and the user can't see which paths existed.

## What Changes

- **Bind-mount paths.** holo lists, under the step, each directory it needs for the stack's bind mounts in `data_dir`: `created <path>` or `exists  <path>`. For a file mount, it lists the file's directory, or the file itself when it exists. Then it closes the step with `✓ bind-mount paths ready: <n> created, <m> existed`. A stack with no bind mounts in `data_dir` gets one note, `· no bind-mount paths under <data_dir>`, instead of the step.
- **Replaced images.** Each removed image appears under the step as `removed image <short ID>`. The step closes with `✓ removed <n> replaced image(s)`, or with `· no replaced images to remove`. When holo keeps the images for a reason, the warning or note it logs today closes the step, as now.
- The other steps of `up`, `down` and `config` already close with a result line, or with the next step and Docker's indented output. They do not change.
- The image line keeps today's rule: it shows the short ID and never the image reference. The example in #64, which showed the reference, is adjusted to this rule.

No command, option, preference or generated file changes. Existing stacks deploy the same way; only the log lines on stderr change.

Non-goals:

- A closing line for steps that the next step already closes, such as `→ pulling images` or `→ creating docker network …`.
- Grouping the steps of `--all` under each stack.
- Changes to the warnings and notes themselves.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`:
  - "How holo removes an image" puts the line of a removed image under the step;
  - a new requirement "Image step result" closes that step;
  - a new requirement "Bind-mount step lines" lists the paths and closes that step.

## Impact

- Code: `crates/holo-docker/src/mounts.rs` (`ensure` reports each path and the counts), `crates/holo-docker/src/deploy.rs` (`prepare_host` logs the step or the note), and `crates/holo-docker/src/images.rs` (`remove` lists and counts).
- Tests: unit tests in `mounts.rs` and `images.rs`; the end-to-end tests in `crates/holo/tests/cli.rs` and `crates/holo/tests/images.rs`.
- README: the example in "Logging" shows the closed steps.
- Issue: delivers #64.
