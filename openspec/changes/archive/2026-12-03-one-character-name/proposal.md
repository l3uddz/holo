## Why

holo accepted a one-character service name, such as `x`. Every template writes `container_name: "<name>"`, and Compose requires at least two characters there, so `holo docker config` and `up` then failed for the whole stack until the service was disabled or removed. This change delivers GitHub issue #412.

## What Changes

- `holo docker new` refuses a one-character name before it creates anything. The name rule says 2 to 63 characters.

## Capabilities

### Modified Capabilities

- `service-management`: create a service from an image.

## Non-goals

- Changing the DNS label check that managed headers and DNS records use.

## Impact

One more refusal of `holo docker new`. A one-character service could never deploy, so no working stack changes.
