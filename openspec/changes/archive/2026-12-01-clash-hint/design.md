## Context

`crates/holo-docker/src/project.rs` lists the project's containers and builds the error. `Deployment::check_project` in `deploy.rs` calls it for `up`, `down` and `holo docker access`.

## Decisions

- **Folder name rule:** `project.rs` derives the project name from the stack folder's last component. It lowercases the name, keeps only `a-z`, `0-9`, `_` and `-`, and trims a leading `_` or `-`. A read-only `docker compose config` with Compose 5.8.1 gave these names: `My.Stack` → `mystack`, `_lead` → `lead`, `-dash` → `dash`, `Ünï Côde` → `ncde`, `a b_c-D9` → `ab_c-d9`, `123` → `123`. A unit test pins them. A folder name that is not UTF-8 counts as not named by hand, so the hint stays as today.
- **Hand-set name:** holo compares the resolved project name with the derived name. holo can't tell `name:` from `COMPOSE_PROJECT_NAME` (from `.env` or `holo env`), so the hint names both.
- **Registered stack:** `check` takes the registry. holo resolves the other folder and each registered path other than the stack's own, and compares them. A path that holo can't resolve matches nothing, so an unreadable folder keeps today's hint. holo already refuses to register two folders whose derived project names are equal, so this case comes from `name:`.
- **Message shape:** the head, then the fix for the stack (`infra`, named by hand, or the folder rename), then either the registered stack or the old-copy offer.

## Risks / Trade-offs

- A future Compose may change its rule for project names. Then the hint may name `name:` when the folder name gave the project its name. The refusal itself does not depend on this rule.
- No secret is involved: the error names only folders, stack names and the project.
