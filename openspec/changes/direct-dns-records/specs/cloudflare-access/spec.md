## MODIFIED Requirements

### Requirement: Cloudflare API token

holo SHALL take the token from `CLOUDFLARE_API_TOKEN` in its environment when non-empty, else from `CLOUDFLARE_API_TOKEN` stored with `holo env`. Without a token, it SHALL fail before any request. The error SHALL say to store a token with `holo env set CLOUDFLARE_API_TOKEN`, and name the permissions it needs.

#### Scenario: No token

- **GIVEN** no token is available
- **WHEN** the user runs `holo docker access dockflare --email me@example.com`
- **THEN** holo fails with an error that names `holo env set CLOUDFLARE_API_TOKEN`
- **AND** the error names the permissions `Zone: Zone: Read`, `Zone: DNS: Edit`, `Zone: Access: Apps and Policies: Read`, `Account: Access: Apps and Policies: Edit`, and `Account: Access: Organizations, Identity Providers, and Groups: Read`
