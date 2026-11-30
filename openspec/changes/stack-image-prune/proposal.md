# Proposal

## Why

At its last step, `holo docker up` runs `docker image prune -a -f`. That removes every image on the host that no container uses, not only the images that this stack replaced. Deploying one stack can therefore delete images that another stack, a rollback, or a tool outside holo still needs (#27). The test host now runs real stacks, so this is a bug to fix before more features.

## What Changes

- `holo docker up` no longer runs `docker image prune -a -f`.
- Instead, `up` notes the images that the stack's containers use right before `docker compose up -d`, and again after it. It then removes each image that it noted before and that none of the stack's containers uses after, with `docker image rm <id>` and no force. Docker itself refuses an image that any container on the host still uses, so holo never removes it.
- holo logs each removed image at `info`, with its name. A refused or failed removal, or a failure to list the stack's containers, only logs and never fails `up`. Before this change, a failed prune failed `up`.
- When `up` cannot read the resolved configuration, it removes no image and says so, because it cannot tell which containers belong to the stack.
- `holo docker down` stays the same: it removes no image, as before.
- No new command, option, preference or generated file. This was the maintainer's decision: there is no switch back to the host-wide prune.

Non-goals:

- Removing images of services that were removed from the stack while the stack was down, or images left from earlier runs. holo only removes what one `up` replaced.
- Pruning build cache, volumes or networks.
- A preference to choose between the stack, host-wide and no pruning.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: "Deploy with up" replaces the host-wide prune with the removal of the images the stack replaced. "Docker output on stderr", whose only scenario was the prune output, is replaced by "Docker output stays off stdout", the same rule with a scenario about the `pull` output.
- `cloudflare-access`: the scenario "Deployment fails after it started containers" uses a failed `docker compose up -d`, because a failed image removal no longer fails the deployment.

## Impact

- Code: `crates/holo-docker/src/deploy.rs` (the last step of `up`), and possibly a small new module for the image list and the removal.
- Tests: the fake `docker` scripts and the expected command lists in `crates/holo/tests/cli.rs`, `access.rs` and `dns.rs`, and new end-to-end tests for the removal.
- README: the command table and any text about the prune.
- Existing stacks deploy the same way. The only difference is which images `up` removes afterwards. Images that another stack or the operator kept, and that the old prune removed, now stay. An operator who wants the old behaviour runs `docker image prune -a` by hand. The README says so; no migration is needed.
- Issue: delivers #27.
