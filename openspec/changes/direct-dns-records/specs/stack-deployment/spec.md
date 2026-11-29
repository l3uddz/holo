## MODIFIED Requirements

### Requirement: Stop with down

`holo docker down` SHALL generate the Compose files, then run `docker compose … down --remove-orphans`. When it manages DNS records, it SHALL first read the resolved configuration with `docker compose … config --format json`. It SHALL keep the `docker_network` network, because other stacks and containers may use it.

#### Scenario: Down keeps the network

- **WHEN** the user runs `holo docker down`
- **THEN** holo removes the stack's containers and runs no `docker network` command

#### Scenario: Down without DNS records

- **GIVEN** `public_ip` is not set
- **WHEN** the user runs `holo docker down`
- **THEN** holo runs no `docker compose … config --format json`
