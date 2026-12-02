## MODIFIED Requirements

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set`, make `${HOLO_DATA_DIR}/<name>` writable, run `holo docker up infra`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, then use the UI at `https://<name>.<public_domain>`, and optionally turn the UI route off with `holo docker override <name> --label dockflare.enable=false`. The lines SHALL name no secret.

#### Scenario: Created from the template

- **GIVEN** `public_domain` is `example.com`, and `media` is the only registered stack
- **WHEN** the user runs `holo docker new dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo docker up infra`, and `https://dockflare.example.com`
- **AND** an `info` line names `holo docker override dockflare --label dockflare.enable=false`
