## Why

Many users keep their stacks in a git repository. Changes from `holo update` (rewritten template files), `holo docker new`, `override`, `enable`, `disable` or a hand edit stay uncommitted. A later `git reset --hard`, or a clone on another host, then deploys old files; this happened on a real host (see #443). The maintainer asked holo to notice the repository and offer to commit and push. This change delivers GitHub issue #466.

## What Changes

- After a successful `holo docker up` or `holo docker down`, holo looks for changes in each git repository that holds a stack the command acted on.
- On a terminal, holo lists the changed files, asks `Commit <n> changed files in <repo>? [y/N]`, commits them with a fixed message, and then asks `Push to <upstream>? [y/N]` when the branch has an upstream.
- An untracked `.env` file is left out unless the user says yes to a separate question that warns it may hold secrets.
- Without a terminal, holo asks nothing. It notes the changes and prints the git commands to run.
- holo never commits its generated `.compose.auto*.yml` files.

No new command, option or preference. No generated file changes. Existing stacks deploy the same way: the commit offer comes after the deploy and never changes its exit code.

## Capabilities

### Modified Capabilities

- `stack-deployment`: a commit offer after `up` and `down`.

## Non-goals

- A `--commit` or `--push` flag, or a preference that turns the offer off or on.
- Asking after `holo update`, `holo docker new`, `override`, `enable` or `disable`; the next `up` asks.
- Creating a repository, setting a remote, or pulling.
- Finding out whether a remote is private.

## Impact

`holo docker up` and `down` run `git` when a stack folder is inside a git work tree and `git` is on `PATH`. With no repository, no `git`, or no changes, the output stays as before.
