## Why

Before `holo docker down` stops a stack, it checks that no container of another folder uses the stack's Compose project. It reads the project name from `docker compose config --format json`, and when that fails it only warns and runs `down`, on the assumption that `down` then fails by itself. A missing service `env_file` breaks that assumption: Compose 5.8.1 fails `config`, but `config --no-env-resolution` and `down --remove-orphans` succeed. So `down` could stop and remove the containers of another folder that uses the same project name. Found in review round 23. This change delivers GitHub issue #452.

## What Changes

- When the first read fails during `down`, holo reads the project name again with `config --no-env-resolution --format json` and runs the folder check with it.
- If that read fails too, holo warns and runs `down` as before.

## Capabilities

### Modified Capabilities

- `stack-deployment`: the project folder check of `down`.

## Non-goals

- Refusing `down` when no read gives the project name.

## Impact

One extra `docker compose config` call when the first one fails during `down`. No command, option, preference or generated file changes.
