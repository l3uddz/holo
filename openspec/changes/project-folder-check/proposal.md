## Why

holo runs `docker compose` from the stack folder, so the folder name is the Compose project name, unless the stack sets `name:`. Docker keeps one set of project names for all its users. When two users on one host each have a stack folder `media`, one user's `holo docker up` runs `up -d --remove-orphans` and removes the other user's containers as orphans. `down` stops them too (#55).

## What Changes

- **`holo docker up` and `holo docker down`** list the containers of the stack's Compose project, with their folder label, before they change anything. When a container comes from a folder outside the stack folder, holo fails for that stack:
  - it names the project and the other folder, and says how to fix it;
  - it runs no further `docker` command for that stack;
  - a run over several stacks stops there, as on any failure.
- **The rule for "another folder":**
  - a folder that no longer exists, or a missing label, does not count;
  - a folder that holo can't read counts, because that is another user's home folder;
  - the stack folder reached through a link, and a folder inside the stack folder, are the stack's own.
- **The `infra` stack** gets its own hint: only one user on a host keeps an infra stack.
- **`holo docker access`** runs the same check among its checks before the deployment, so a clash leaves `compose.local.yml` as it was and starts nothing.
- **`down`** now reads the resolved configuration once, for the project name. When it can't, it warns and still runs `docker compose down`.
- **The image step of `up`** drops its own folder check. Every `up` that reaches it has passed the new check, so a moved stack gets its image cleanup again.
- **README:** a short "Shared hosts" note in "Several stacks".

**Non-goals:**
- project names that depend on the user;
- an option that skips the check;
- a check in `holo stack add`, `holo stack new` or `holo docker config`;
- an infra stack for each user;
- clashes of service names or networks between users;
- the container stops of `holo backup`;
- a user who deletes a folder while its containers run;
- changes to Docker during a run.

**Commands, options, preferences and files:**
- changes `holo docker up`, `holo docker down` and `holo docker access`;
- adds no option, preference or generated file.

Existing stacks deploy the same way. A stack whose project has only its own containers sees no change, so no migration note is needed.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-deployment`: the project folder check on `up` and `down`, the order of `up`, the configuration read of `down`, and the image step without its folder check.
- `cloudflare-access`: the project folder check among the checks before the deployment.

## Impact

- `crates/holo-docker`: a new module `project.rs`, and `deploy.rs`, `access.rs` and `images.rs`.
- Tests in `crates/holo/tests/cli.rs`, `access.rs`, `images.rs` and `dns.rs`, and unit tests.
- The README "Several stacks" section, and the module list in `AGENTS.md`.

Delivers #55.

Fable made the design decisions for the maintainer: refuse with no override, one `docker ps` that reads the folder label, and the rule on how the label resolves.
