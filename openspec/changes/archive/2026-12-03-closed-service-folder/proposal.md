## Why

`holo docker up` and `config` found a stack's services with a lenient lookup: an entry holo could not enter to look for `compose.yml` counted as no service. When holo could not enter one service folder, `config` said `configuration is valid` and `up` ran `up -d --remove-orphans` without that service, which removes its running container, with no warning. `holo update` and `holo backup` already refuse such a stack. Found in review round 27. This change delivers GitHub issue #467.

## What Changes

- `holo docker up` and `holo docker config` check the stack folder strictly first, and fail with the message that `holo backup` already gives, before any `docker compose` command or file change.
- `holo docker down` is unchanged, because it removes the whole project anyway.

## Capabilities

### Modified Capabilities

- `stack-deployment`: service folders holo cannot check.

## Non-goals

- Telling a closed service folder from a closed folder that is no service.
- Changing `ls`, `enable`, `disable` or the duplicate-name warning.

## Impact

A stack with a folder holo cannot enter, such as a data folder that a container owns with mode 0700 in the stack root, no longer deploys until the folder is readable or moved. Such a stack already fails `holo backup` and shows `failed` in `holo update`. `docs/upgrade-notes.md` explains it. Nothing is marked breaking.
