## Why

`holo docker new --image` writes a `compose.yml` that follows holo's conventions, but a hand-written or agent-written one can miss them. In a real case an agent wrote a service without `user:`, so its container ran as root. This change delivers GitHub issue #436.

## What Changes

- `holo docker config` and `holo docker up` warn about each service that breaks a convention. The warning names the service and the fix. It never stops the command.
- The checks:
  - `user`: the service sets no `user:`.
  - `mounts`: a writable bind-mount source outside `data_dir` and the stack folder, which `holo backup` does not cover.
  - `secrets`: an `environment` key whose name holds `TOKEN`, `PASSWORD`, `PASSWD`, `SECRET`, `KEY` or `APIKEY` as a word, with a literal value instead of `${NAME}`. The warning names the key, never the value. A key that ends in `_FILE` holds a path and is left out.
  - `literals`: a literal `TZ` equal to `timezone`, or a literal `user:` equal to `uid:gid`, gets a hint to use `${HOLO_TIMEZONE}` or `${HOLO_UID}:${HOLO_GID}`.
- The label `holo.check.<check>: "false"` turns one check off for a service, such as an image that must start as root.
- Services from a managed template file, and their helpers, are not checked: holo writes them.
- To tell a literal from a `${NAME}`, holo reads the configuration once more with `docker compose config --no-interpolate --format json`. If that fails, holo skips the `secrets` and `literals` checks.

## Capabilities

### Modified Capabilities

- `stack-deployment`: convention warnings on `config` and `up`.

## Non-goals

- Refusing a deploy, or checking files that holo does not include.
- Other conventions, such as healthchecks or restart policies.

## Impact

More warnings on stacks that break a convention, and one more `docker compose config` call per stack on `config` and `up`. No deploy changes.
