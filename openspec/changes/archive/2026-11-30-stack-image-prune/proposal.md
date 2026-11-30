# Proposal

## Why

At its last step, `holo docker up` runs `docker image prune -a -f`. That removes every image on the host that no container uses, not only the images that this stack replaced. Deploying one stack can therefore delete images that another stack, a rollback, or a tool outside holo still needs (#27). The test host now runs real stacks, so this is a bug to fix before more features.

## What Changes

- `holo docker up` no longer runs `docker image prune -a -f`.
- Instead, `up` notes the images of the stack's own service containers right before `docker compose up -d`, and the images of all the project's containers after it. An image used before and not after is a candidate.
- holo removes a candidate when it has no tag left, which is the common case after a pull. A candidate with one tag goes only when it is the plain tag the stack used, that tag still resolves to it, and no service in the stack's configuration still names it by that tag (a service scaled to zero, for example). A service that names an image by ID or digest keeps it too, with or without a tag. A candidate that is already gone is skipped. Any other tag keeps it, so an operator keeps an image by tagging it once more. A locally built image whose only tag is the stack's old one is removed, as the old prune removed it. holo removes nothing while a container on the host has an image mount, which Docker's containerd store does not check on removal.
- holo removes with `docker image rm --no-prune <id>`, without force, so Docker also refuses an image that any container uses, whoever owns it, and keeps parent images. These commands get the same Docker environment as `docker compose`.
- holo logs each removed image at `info` by its short ID, never by its reference, which may hold an interpolated value.
- When in doubt, holo keeps the images: the configuration cannot be read, another directory shares the project name, a listing or lookup fails or is incomplete. These cases warn or log and never fail `up`. Before this change, a failed prune failed `up`.
- `holo docker down` stays the same: it removes no image.
- No new command, option, preference or generated file. This was the maintainer's decision: there is no switch back to the host-wide prune.

Non-goals:

- Removing images that an earlier `up` replaced, or that are left from before this release. holo only removes what one `up` replaced.
- Removing images with another tag, or with a digest reference among their tags.
- Seeing needs Docker cannot show: a stack that is down without containers, a service in an inactive profile or a Dockerfile that names a local image.
- A service without containers that spells an image differently from the stack's containers (`docker.io/library/redis:7` against `redis:7`).
- Guarding against other machines that drive the same daemon, or against changes someone makes by hand while `up` runs.
- Pruning build cache, volumes or networks.
- A preference to choose between the stack, host-wide and no pruning.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: "Deploy with up" replaces the host-wide prune with the removal of the images the stack replaced. "Docker output on stderr", whose only scenario was the prune output, is replaced by "Docker output stays off stdout", the same rule with a scenario about the `pull` output.
- `cloudflare-access`: the scenario "Deployment fails after it started containers" uses a failed `docker compose up -d`, because a failed image removal no longer fails the deployment.

## Impact

- Code: a new module `crates/holo-docker/src/images.rs`, the last step of `up` in `crates/holo-docker/src/deploy.rs`, `project_name` moved to `compose.rs`, and the help text of `up`.
- Tests: the fake `docker` scripts and the expected command lists in `crates/holo/tests/cli.rs` and `access.rs`, and new end-to-end tests in `crates/holo/tests/images.rs` for the removal.
- README: the command table and any text about the prune.
- Existing stacks deploy the same way. The only difference is which images `up` removes afterwards. Images that another stack or the operator kept, and that the old prune removed, now stay. An operator who wants the old behaviour runs `docker image prune -a` by hand. The README says so; no migration is needed.
- Verification before merge: the removal rules against real Docker, in the classic and the containerd image store.
- Issue: delivers #27.
