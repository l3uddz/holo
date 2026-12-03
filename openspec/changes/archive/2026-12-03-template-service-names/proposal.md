## Why

`holo docker new` checked service folder names only. A template's `compose.yml` also defines helper services named after the template service, such as `autoheal-socket-proxy`. After the `autoheal` template, `holo docker new infra/autoheal-socket-proxy --image redis:7` succeeded, and Compose merged the two definitions without a word: the user's image ran with the proxy's Docker socket mount, and autoheal lost its proxy. The reverse order did the same. This change delivers GitHub issue #401.

## What Changes

- `holo docker new` refuses a name that a template service in the same stack, enabled or disabled, defines for a helper.
- `holo docker new --template` refuses a template whose helper name a service or another helper of the same stack already uses.
- Both refusals come before anything is created.

## Capabilities

### Modified Capabilities

- `service-management`: create a service from an image.

## Non-goals

- A check in `up` or `config`: existing stacks deploy as before. Across stacks, the same `container_name` already fails loudly at `up`.

## Impact

Two more refusals of `holo docker new`. No template text changes, so no template version changes.
