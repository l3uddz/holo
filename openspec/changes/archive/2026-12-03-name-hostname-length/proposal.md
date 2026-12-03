## Why

holo's image template writes `hostname: "<name>.internal"`. Docker refuses a hostname over 64 bytes when it creates the container, so `holo docker new` accepted names of 56 to 63 characters for a service that then failed at `up`. This change delivers GitHub issue #419.

## What Changes

- `holo docker new` refuses a name over 55 characters before it creates anything. The name rule says 2 to 55 characters.

## Capabilities

### Modified Capabilities

- `service-management`: create a service from an image.

## Non-goals

- Changing the DNS label check that managed headers, routes and DNS records use for existing services.

## Impact

One more refusal of `holo docker new`. An image service with such a name could never start, and existing services are not checked again.
