## MODIFIED Requirements

### Requirement: Ingress preferences

`tunnel_network` SHALL set the prefix for per-stack tunnel networks (`<tunnel_network>_<stack>`) and SHALL default to `holo_tunnel`. `dockflare_public_group` SHALL name the Dockflare Access group for public routes and SHALL default to `public-default-bypass`. `dockflare_private_group` SHALL name the group for private routes and SHALL default to `authenticated-default`. The group defaults are Dockflare's built-in policies.

#### Scenario: Custom private group

- **WHEN** the user runs `holo config set dockflare_private_group authenticated-sso`, then `holo config get dockflare_private_group`
- **THEN** stdout is `authenticated-sso`

#### Scenario: Ingress defaults

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get tunnel_network`
- **THEN** stdout is `holo_tunnel`

### Requirement: Direct network preference

`direct_network` SHALL set the prefix for per-stack direct networks (`<direct_network>_<stack>`) and SHALL default to `holo_direct`.

#### Scenario: Direct network default

- **GIVEN** an empty config file
- **WHEN** the user runs `holo config get direct_network`
- **THEN** stdout is `holo_direct`
