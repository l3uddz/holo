# Spec Delta

## MODIFIED Requirements

### Requirement: Stack and service overview

The screen SHALL list registered stacks in the order of `holo docker ls`. It SHALL show the selected stack's path and service rows in name order. The overview SHALL read existing files without changing them. The route column SHALL use the holo labels when the holo hostname is set. Otherwise, it SHALL show a `tunnel` route when `dockflare.enable` is `true` and the Dockflare hostname is set.

#### Scenario: File and container facts

- **WHEN** a stack has a service directory, a managed template, and a Compose helper with a container
- **THEN** the service row shows whether it is enabled, whether it has `compose.local.yml`, and its template version, update, or edited state
- **AND** the helper has a dim row without an enabled value
- **AND** the route shows its kind and hostname only when the hostname is present

#### Scenario: Dockflare tunnel route

- **WHEN** a container has no holo ingress hostname and `dockflare.enable` is `true` with a non-empty `dockflare.hostname`
- **THEN** its route shows `tunnel` and the Dockflare hostname

#### Scenario: Holo route takes priority

- **WHEN** a container has a non-empty `holo.ingress.hostname` and also has enabled Dockflare route labels
- **THEN** its route shows the kind and hostname from the holo labels

#### Scenario: Missing or disabled Dockflare route

- **WHEN** a container has no holo ingress hostname
- **AND** `dockflare.enable` is absent or has a value other than `true`, or `dockflare.hostname` is empty
- **THEN** the Dockflare labels give it no route

#### Scenario: Disabled or missing stack

- **WHEN** a stack is disabled, missing, or unreadable
- **THEN** the stack is listed and the screen shows its state
- **AND** a disabled stack is dim

#### Scenario: Several containers

- **WHEN** a Compose service has several containers
- **THEN** its row shows the worst state and the container count
- **AND** each stack shows its running and total container counts, or `–` when it has no containers

### Requirement: Refresh

The screen SHALL reload configuration and refresh every three seconds. It SHALL also refresh when the user presses `r` or an action ends. Each refresh SHALL use one host-wide `docker ps -a` filtered by `label=holo.managed=true`.

#### Scenario: Docker unavailable

- **WHEN** Docker fails
- **THEN** the screen still lists facts from files, shows `unknown` for container state and `?` for each stack's container count, and shows `docker unavailable` in the header

#### Scenario: Configuration unavailable

- **WHEN** configuration fails to load during a refresh
- **THEN** the screen keeps the last view and shows the error in the header

#### Scenario: Safe container fields

- **WHEN** a refresh queries Docker
- **THEN** it requests only the stack and Compose service labels, state, status, the holo ingress kind and hostname, and the `dockflare.enable` and `dockflare.hostname` labels
- **AND** it matches the stack label to the registered directory name and ignores containers outside those directories
