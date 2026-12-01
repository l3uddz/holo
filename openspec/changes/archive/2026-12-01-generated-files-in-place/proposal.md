# Proposal

## Why

An interruption during Compose resolution can leave a stack without its ingress file. An interruption during service listing can leave the old labels file paired with a new auto file that omits services those labels name.

## What Changes

- Keep the old ingress file until holo knows the new routes or knows that resolution failed.
- List services with a staged auto file in the stack root. Publish the labels and auto files together after the listing.
- Preserve the Compose project directory and deployment behavior for existing stacks. This change covers generated files and their Compose arguments. Signal handling is planned separately in #156.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `compose-generation` covers staged service listing and publishing.
- `service-ingress` covers when holo replaces or removes the ingress file.
- `stack-deployment` records the resulting command sequences and refusal behavior.

## Impact

This delivers #154 and #155. It affects generated Compose files in `holo docker up`, `down`, `config`, and commands that resolve the configuration through the same code.
