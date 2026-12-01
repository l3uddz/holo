## 1. The check

- [x] 1.1 Add `project.rs` with the `docker ps` command, the line parser, the rule on how a folder label resolves, and the message with the `infra` hint. Call it from `up` and `down` in `deploy.rs` and from the deployment of `holo docker access`. Remove the folder check of the image step in `images.rs`. Add unit tests for each branch of the rule, permission denied included, and for the parser. Add end-to-end tests in `crates/holo/tests/cli.rs` and `access.rs`, and update the command lists in `cli.rs`, `access.rs`, `images.rs` and `dns.rs`. Commit: `fix(docker): refuse a project that another folder uses`.

## 2. Docs and checks

- [x] 2.1 Add a short "Shared hosts" note to the README section "Several stacks", and `project.rs` to the module list in `AGENTS.md`. Commit: `docs(readme): describe stacks on a shared host`.
- [ ] 2.2 Run `openspec validate --all --strict` and `mise run ci`.
