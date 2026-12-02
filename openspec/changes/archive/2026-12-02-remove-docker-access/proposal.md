## Why

`holo docker access` puts the Dockflare UI route behind Cloudflare Access through the Cloudflare API. It is a large command: checks, questions, a deploy, verification, and recovery when a step fails. Dockflare already protects its UI with its own login, and a user who does not need the UI can turn its route off. Putting the UI behind SSO can also lock the user out of the tool that manages Access. This change delivers GitHub issue #321.

## What Changes

- Remove the command `holo docker access` and its options `--email`, `--login`, `--group`, `--check` and `--yes`.
- Remove the Access client and the login probe from `holo-cloudflare`, and the debug-only variable `HOLO_CLOUDFLARE_PROBE`. The token now needs only `Zone: Zone: Read` and `Zone: DNS: Edit`.
- The next steps after `holo docker new --template dockflare` say how to turn the UI route off instead of naming `holo docker access`.
- The Dockflare template's comment says to set a strong password in the setup wizard. Its version goes from 7 to 8, so `holo update` rewrites the managed files. The services stay the same.

## Capabilities

### Removed Capabilities

- `cloudflare-access`. Its token rules move to `direct-dns`.

### Modified Capabilities

- `direct-dns` takes the token, privacy, API error and test address rules.
- `stack-deployment` drops the parts about `holo docker access`.
- `service-management` changes the next steps of the Dockflare template.

## Non-goals

- Changes to the Dockflare UI route itself. It stays public behind Dockflare's own login.
- Changes to the DNS records of direct routes.

## Impact

The change removes one command. It adds no preference and no generated file. Existing stacks deploy the same way. A Dockflare route that `holo docker access` set up keeps its labels in `compose.local.yml`, and Dockflare keeps applying them.
