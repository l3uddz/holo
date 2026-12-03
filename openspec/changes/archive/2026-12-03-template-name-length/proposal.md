## Why

Every template reaches its socket proxy at `<name>-socket-proxy`, one DNS label, which holds at most 63 bytes. The 55-character cap of #421 let a template name of 51 to 55 characters through: `holo docker new` and `up` succeeded, but the controller could not resolve its proxy, and only the container logs showed why. This change delivers GitHub issue #423.

## What Changes

- `holo docker new --template` refuses a name whose longest helper name would pass 63 characters: at most 50 characters, derived from the template's helper suffixes. `--image` keeps 55.

## Capabilities

### Modified Capabilities

- `service-management`: template option.

## Non-goals

- Checking existing services again; `holo update` and `up` keep accepting them.

## Impact

One more refusal of `holo docker new --template`. No template text changes, so no template version changes.
