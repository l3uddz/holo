## Why

Review round 29 found that `holo restore --config --overwrite-config` can keep the previous secret store as `env.toml.replaced-<time>`. With the config folder inside a stacks repository, the git commit offer of #466, which is in no release yet, treated that copy as an ordinary change. It got no secrets question, and one `y` committed every stored secret. A `.gitignore` entry for `env.toml` does not cover the copy.

This change delivers GitHub issue #476.

## What Changes

- Untracked files named `env.toml.<name>`, such as the copy a restore keeps, go to the separate secrets question, like `.env.<name>`.

## Capabilities

### Modified Capabilities

- `stack-deployment`: offer to commit stack changes.

## Non-goals

- Sharing the restore's suffix between `holo-backup` and `holo-docker`. The name rule needs no knowledge of it.

## Impact

No command, option or preference change. The offer asks one more question when such a file is untracked.
