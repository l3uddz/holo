# Tasks

## 1. Generate hidden files and migrate stacks

- [x] 1.1 Commit as `feat(docker): hide the generated compose files with a dot`. Rename the generated files, migrate regular files at the three former paths, and restore them on refusal. Check generation, Compose arguments and rollback with fake Docker. Check that the config archive excludes both forms.

## 2. Document the migration

- [ ] 2.1 Commit as `docs(docker): name the hidden generated compose files`. Update the docs and agent guide, describe automatic migration in the upgrade notes, and verify links with `mise run links`.

## Workflow follow-up

- Sync and archive the change as `chore(openspec): archive the hidden auto files change`.
- Run `openspec validate --all --strict` and `mise run ci`.
