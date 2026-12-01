## Why

Since #55, `holo docker up` and `down` refuse a Compose project when its containers come from another folder. The server check of 0.13.0 found two faults in the hint (#105):

- It always suggests a new folder name. When `name:` or `COMPOSE_PROJECT_NAME` gave the project its name, a new folder name does not help.
- It always offers `docker compose -p <project> down` for an old copy. The other folder can be one of the user's own registered stacks, which is live, and that command would stop it.

## What Changes

- **A project named by hand:** when the project name differs from the name that Compose derives from the stack folder, the hint says that `name:` or `COMPOSE_PROJECT_NAME` gave the name, and to change it. It no longer suggests a new folder name. Compose derives the name from the folder name in lowercase, without characters other than `a-z`, `0-9`, `_` and `-`, and without a leading `_` or `-`.
- **A registered stack:** when the other folder is another registered stack of this user, the hint names that stack and does not offer `docker compose -p <project> down`.
- Every other clash keeps today's hint. `infra` keeps its own hint, without the `down` offer for a registered stack.
- **`docs/stacks.md`:** describes the two cases.

**Non-goals:**
- telling `name:` apart from `COMPOSE_PROJECT_NAME`;
- a hint for another user's registered stacks;
- any change to when the check refuses.

**Commands, options, preferences and files:** changes the error of `holo docker up`, `down` and `access` on a clash. It adds no option, preference or file.

Existing stacks deploy the same way.

## Capabilities

### New Capabilities

### Modified Capabilities

- `stack-deployment`: two scenarios for the hint of "One folder for each Compose project".

## Impact

`crates/holo-docker/src/project.rs`, `crates/holo-docker/src/deploy.rs`, `crates/holo/tests/cli.rs`, `docs/stacks.md`.
