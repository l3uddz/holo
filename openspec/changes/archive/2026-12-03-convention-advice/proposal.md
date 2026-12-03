## Why

The convention warnings of `holo docker config` and `up` (new in 0.19.0) missed or misled in three cases, found in review round 21. This change delivers GitHub issue #446.

- The secret and `TZ` checks read `environment` only as a map. Without interpolation, Compose keeps a list as a list, and it merges the environment of `compose.yml` and `compose.local.yml` into a list. So a service made by `holo docker new --image`, which writes `- TZ=…`, and every service with an `--env` override were never checked. Number values were skipped too.
- For a key such as `db_password`, the secret warning named `holo env set db_password`, which holo refuses: stored names are uppercase.
- For a helper container such as `web-db` in the folder `web`, the mount warning suggested `${HOLO_DATA_DIR}/web-db`. Backup covers only `data_dir/<service folder>`, so data moved there is left out of every backup.

## What Changes

- The checks read `environment` as a map (string and number values) and as a list of `KEY=value` entries.
- The secret warning names the key, its uppercase spelling, or `<NAME>`, whichever `holo env set` accepts first.
- The mount warning names `${HOLO_DATA_DIR}/<name>` only for a service that has its own folder, and `${HOLO_DATA_DIR}/<service folder>` otherwise.

## Capabilities

### Modified Capabilities

- `stack-deployment`: convention warnings.

## Non-goals

- Treating a `$$`-escaped value as a literal, or warning about mounts under `data_dir` outside every service folder.

## Impact

Warnings only; no command fails differently. `holo-config` exports `is_variable_name`, the rule of `holo env set`.
