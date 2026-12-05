# Tasks

## 1. Guidance core and `holo agent init`

- [x] 1.1 Add `crates/holo-docker/src/guidance.md` (the block body: run `holo agent` first, holo acts on the folders `holo stack ls` shows, changes go on a branch in that checkout and not in a git worktree, switch back and pull after the merge, deploy only when asked, holo writes and `holo update` refreshes the block) and `guidance.rs` with `VERSION = 1`, the pure block parser and text builder, and the test that pins `(VERSION, sha256)`. Verify with unit tests for absent, current, older, newer, two blocks, missing end marker, and a file without a final newline. Commit: `feat(docker): add the versioned agent guidance block`
- [x] 1.2 Share the repository lookup: `git::top` used by `git.rs` and by the guidance folder lookup (git top, else `stacks_dir` when the stack is inside it, deduplicated). Verify with the existing `git.rs` tests and new unit tests for one repository with two stacks, a stack under `stacks_dir` without git, and a stack outside both. Commit: `refactor(docker): share the repository lookup of the git offer`
- [x] 1.3 Write the files with `files::Dir`: `AGENTS.md` (create, append, replace older, keep newer), `CLAUDE.md` with `@AGENTS.md`, `GEMINI.md` with `@./AGENTS.md`, links to the import files left alone, a link or malformed `AGENTS.md` stopping the folder. Add the public `init` and the `holo agent init` subcommand (`args_conflicts_with_subcommands`), with exit 1 when a folder fails. Add the block to `holo_agent::texts()`. Verify with end-to-end tests in `crates/holo/tests/cli.rs` for each scenario of "Write AGENTS.md", "Write CLAUDE.md and GEMINI.md" and "Safe guidance writes", with real git in temporary folders, and with the command-parse test. Commit: `feat(agent): write holo guidance into the agent files with holo agent init`
- [ ] 1.4 Update `docs/agents.md`: replace "add this line" with `holo agent init` and the offer, show the block, say that `holo update` refreshes it and to keep notes outside it, and add "Make changes on a branch". Update AGENTS.md (crate map: `guidance.rs`; rule: a change to `guidance.md` raises `guidance::VERSION` and its pinned hash). Verify with `mise run docs` and `mise run links`. Commit: `docs(agent): document holo agent init and the guidance block`

## 2. One-time offer after up and down

- [ ] 2.1 Add the record of offered folders (`XDG_STATE_HOME` or `~/.local/state`, `holo/agent-guidance-offered`, atomic save), and `guidance::offer` with an injected ask, the log-level and terminal checks of `git.rs`, the note without a terminal, recording before asking, and warnings that keep the exit code. Call it from `deploy_and_offer` before `git::offer`. Verify with unit tests for accept, decline, no terminal, block present, `-q` and a record that cannot be saved, and end-to-end tests in `cli.rs` for "No terminal" and "Guidance already there", which also check that the second run notes nothing and that the commit-offer note counts the new files. Commit: `feat(docker): offer agent guidance once after up and down`
- [ ] 2.2 Update `docs/deploy.md` ("Keep stacks in git": the offer, its record, and the branch-not-worktree advice) and the overview topic `crates/holo-agent/topics/overview.md` (branch rule; ask the user before `holo agent init` when holo suggests it). Verify with a unit test in `holo-agent` that the overview names the branch rule, and with `mise run docs` and `mise run links`. Commit: `docs(deploy): describe the guidance offer and live changes on a branch`

## 3. Refresh in holo update

- [ ] 3.1 Add `guidance::refresh(config, check)` and its report, call it after `update_templates` in `crates/holo-update/src/update.rs`, add the `--check` rows after the template rows, and fail the run when it failed. Verify with tests in `crates/holo/tests/update.rs` for "Older block", "No block", "Older block in a check" and "File without a block in a check". Commit: `feat(update): refresh older agent guidance blocks`
- [ ] 3.2 Update `docs/updating.md` with the guidance rows and the refresh. Verify with `mise run docs`. Commit: `docs(update): describe the agent guidance refresh`

## 4. Checkout warning

- [ ] 4.1 Add `crates/holo-docker/src/checkout.rs` and call it for `holo docker new`, `override`, `config`, `up` and `down`. Verify with end-to-end tests in `cli.rs` that make a repository with a registered stack and a `git worktree add` checkout: a warning from the worktree, none from the registered checkout, none from an unrelated repository or outside git. Update the AGENTS.md crate map. Commit: `feat(docker): warn when holo runs in another checkout of a stack`
- [ ] 4.2 Note the warning in `docs/deploy.md` and in "If something goes wrong" of `docs/agents.md`. Verify with `mise run links`. Commit: `docs(deploy): explain the other-checkout warning`

## 5. Caddy certificate note

- [ ] 5.1 Add to "If something goes wrong" in `docs/caddy.md`: right after a switch from the tunnel, the first certificate can fail for a few minutes while Let's Encrypt still has the tunnel's address cached; Caddy retries on its own. Verify with `mise run docs`. Commit: `docs(caddy): note the first certificate after a switch from the tunnel`

## 6. Integration

- [ ] 6.1 Run `mise run ci` and fix every finding. Verify it exits with 0.

## Workflow follow-up

- Sync the delta specs into `openspec/specs/`, archive the change with `openspec archive agent-guidance-files --yes --skip-specs`, and run `openspec validate --all --strict`, in the same PR, before review.
- After the release, run `holo docker up` (or `holo agent init`) on each host and commit the agent files on a branch of each stacks repository.
