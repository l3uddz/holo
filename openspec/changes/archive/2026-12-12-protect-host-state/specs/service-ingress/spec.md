# Spec Delta

## ADDED Requirements

### Requirement: Stack network keys used by ingress

If a stack already declares a network key that holo would generate for a route, `holo docker config` and `up` SHALL exit with 1, name the key and tell the user to rename it. Holo SHALL NOT write a conflicting ingress override or start containers. This applies to `holo_tunnel` and `holo_direct` only when holo needs to declare that key.

#### Scenario: A tunnel route would change another service's network

- **GIVEN** a stack declares `holo_tunnel` for an unrelated service and another service needs a tunnel network
- **WHEN** the user runs `holo docker config`
- **THEN** holo fails and names `holo_tunnel` without publishing a conflicting override

#### Scenario: A direct route needs an existing key

- **GIVEN** the stack declares `holo_direct` and a direct route needs that key
- **WHEN** the user runs `holo docker up`
- **THEN** holo fails before starting containers and names `holo_direct`

#### Scenario: The stack uses a key holo leaves alone

- **GIVEN** only a tunnel route needs a network and the stack declares `holo_direct`
- **WHEN** the user runs `holo docker config`
- **THEN** the stack keeps its own direct network and validation succeeds
