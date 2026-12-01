## ADDED Requirements

### Requirement: Services of a disabled stack

`holo docker ls` SHALL list the services of a disabled stack with each service's own state on stdout. It SHALL note on stderr that the stack is disabled and that `holo docker up` skips it. `holo docker new`, `enable`, `disable` and `override` SHALL work in a disabled stack as in any other.

#### Scenario: List a disabled stack

- **GIVEN** the disabled stack `media` with the enabled service `plex`
- **WHEN** the user runs `holo docker ls media`
- **THEN** stdout has the line `enabled   plex`, and stderr notes that `media` is disabled
