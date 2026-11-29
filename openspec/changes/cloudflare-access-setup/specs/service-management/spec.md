# Spec Delta

## MODIFIED Requirements

### Requirement: Next steps after a Dockflare template

After it creates a service from the Dockflare template, holo SHALL log `info` lines with the next steps: create a tunnel, store its token and ID with `holo env set TUNNEL_TOKEN` and `holo env set TUNNEL_ID`, set `public_domain`, make `${HOLO_DATA_DIR}/<name>` writable by `uid`, run `holo docker up`, open the setup wizard at `127.0.0.1:5000` through an SSH tunnel, and optionally turn on the UI route with `holo docker access <name> --email <you>`. The lines SHALL name no value.

#### Scenario: Created from the template

- **WHEN** the user runs `holo docker new core dockflare --template dockflare`
- **THEN** stderr holds `info` lines that name `holo env set TUNNEL_TOKEN`, `holo env set TUNNEL_ID`, `holo config set public_domain`, and `holo docker up`
- **AND** an `info` line names `holo docker access dockflare --email`
