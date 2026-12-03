## 1. Guard the git offer

- [x] 1.1 Ask separately for untracked `.env`, `.env.<name>`, `<name>.env` and `env.toml` files, with the store name from `holo-config`. Unit tests.
- [x] 1.2 Skip the offer on unmerged files. A unit test with a conflicted `git stash pop`.
- [x] 1.3 Drop the inherited repository-selection variables from holo's git commands. An end-to-end test with `GIT_DIR` set.
- [x] 1.4 Make no offer below the info log level (`-q`). A unit test.
- [x] 1.5 Update the spec and `docs/deploy.md`, and finish with `mise run ci`.
