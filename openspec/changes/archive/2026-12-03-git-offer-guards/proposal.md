## Why

Review round 28 found four gaps in the git commit offer of #471, which is in no release yet:

- With `HOLO_CONFIG` inside the stacks repository, an untracked `env.toml`, the store of `holo env`, counted as an ordinary change, so one `y` committed every stored secret. Untracked `.env.local` or `prod.env` files were not asked about either.
- An unmerged file, after a conflicted `git stash pop` or merge, was offered as an ordinary change, and `git add` marked the conflict as resolved with its markers.
- An exported `GIT_DIR` or `GIT_WORK_TREE` made holo's git commands act on another repository than the one that holds the stack.
- With `-q`, the file list was hidden while the commit question still appeared.

This change delivers GitHub issue #474.

## What Changes

- Untracked files named `.env`, `.env.<name>`, `<name>.env` or `env.toml` go to the separate secrets question.
- A repository with unmerged files gets no offer, with a note.
- holo's git commands drop the inherited repository-selection variables.
- `-q` makes no offer.

## Capabilities

### Modified Capabilities

- `stack-deployment`: offer to commit stack changes.

## Non-goals

- Following links to find secret files under other names.
- Matching the exact path of the active `env.toml` instead of its name.

## Impact

No command, option or preference change. The offer asks one more question when such files are untracked, and holo makes no offer in the cases above.
