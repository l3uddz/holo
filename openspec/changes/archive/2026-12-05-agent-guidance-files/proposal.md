# Proposal

## Why

Delivers #489. A coding agent that works in a git worktree of a stacks
repository does not see that holo acts on the registered stack folders, not
on its checkout. In a recent live change the agent ran `holo docker new` and
`holo docker up` against the registered checkout while its edits sat in a
worktree, and then moved the registered checkout to an unmerged commit so the
deploy matched its pull request. `holo agent` says that holo never acts on
the current folder, but nothing puts that in front of the agent in the
repository it works in, and nothing says how to make a live change instead.

## What Changes

- New command `holo agent init`. It writes holo's guidance for coding agents
  into the folder of each registered stack's repository: a marked, versioned
  block in `AGENTS.md`, and a line in `CLAUDE.md` and `GEMINI.md` that
  imports `AGENTS.md`. It creates missing files and appends to existing ones.
  It leaves the rest of each file as it is.
- After `holo docker up` or `holo docker down` succeeds, holo offers once per
  folder to run that command, before the git commit offer. On a terminal it
  asks. Without one it notes the command. Either way it records the folder
  and does not offer again.
- `holo update` refreshes a guidance block older than the one in this holo,
  as it rewrites older managed template files. `holo update --check` shows a
  row for each block.
- `holo docker new`, `override`, `config`, `up` and `down` warn when they run
  inside another checkout, such as a worktree, of the repository that holds a
  registered stack. The warning names the folder that holo acts on.
- The guidance block, the overview of `holo agent`, `docs/agents.md` and
  `docs/deploy.md` tell agents and users to make live changes on a branch in
  the registered checkout, not in a worktree.
- `docs/caddy.md` notes that the first certificate can fail for a few minutes
  after a switch from the tunnel, while Let's Encrypt still has the old
  address cached.

New files that holo writes: the guidance block in `AGENTS.md` and the import
lines in `CLAUDE.md` and `GEMINI.md`, in each stacks repository the user
accepts, and the state file
`$XDG_STATE_HOME/holo/agent-guidance-offered` (else
`~/.local/state/holo/agent-guidance-offered`), which records the folders
already offered. No preference, `HOLO_*` variable or option changes.

Existing stacks deploy the same way. The offer and the warning only add
lines to the output, and the offer never changes an exit code. No upgrade
note is needed.

## Non-goals

- holo does not change, move or delete any other text in the agent files. It
  does not write through a link and does not write to a file it finds
  malformed.
- holo does not detect hand edits inside the block. The block says that holo
  owns it, and a refresh replaces it.
- No other agent file, such as `.cursorrules` or `.github/copilot-instructions.md`.
- The worktree warning never changes what holo acts on. holo still acts only
  on the registered stacks.
- No guidance for a stack folder that is outside every git repository and
  outside `stacks_dir`.

## Capabilities

### New Capabilities

- `agent-guidance-files`: the guidance that holo writes into the agent files
  of a stacks repository: where, the block format, `holo agent init`, the
  one-time offer, its record, and the refresh by `holo update`.

### Modified Capabilities

- `agent-guide`: the overview tells agents that changes go on a branch in the
  registered checkout, not in a worktree, and to ask the user when holo
  suggests `holo agent init`. The texts that the command test parses
  include the guidance block.
- `stack-deployment`: `new`, `override`, `config`, `up` and `down` warn
  inside another checkout of a registered stack's repository. (The guidance
  offer after `up` and `down` belongs to `agent-guidance-files`.)
- `updates`: `holo update` refreshes older guidance blocks, and `--check`
  lists them.
- `terminal-ui`: the command palette also lists a group that runs with
  arguments of its own, so it shows both `agent` and `agent init`.

## Impact

- `crates/holo-docker`: a new `guidance.rs` (target folders, block, offer,
  refresh) and a new `checkout.rs` (the worktree warning), both using git as
  `git.rs` does. `lib.rs` calls the offer before `git::offer`.
- `crates/holo-agent`: the `init` subcommand and the overview text.
- `crates/holo-update`: the guidance step after the template step, and its
  `--check` rows.
- `crates/holo/tests/cli.rs` and `crates/holo/tests/update.rs`: end-to-end
  tests with real git in temporary folders.
- Docs: `docs/agents.md`, `docs/deploy.md`, `docs/caddy.md`,
  `docs/updating.md`. AGENTS.md: the two new modules.
