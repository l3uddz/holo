## MODIFIED Requirements

### Requirement: Choose registered stacks

`holo docker up`, `down`, `config` and `ls` SHALL take registered stack names as words, or none. With no name, they SHALL act on every registered stack in name order apart from `infra`. With names, they SHALL act on those stacks in the order given, each once. An unknown name SHALL fail with the registered names, before any stack runs. With none registered, they SHALL fail with a hint to run `holo stack new <name>` or `holo stack add <name>`. No `holo docker` command SHALL use the current folder.

#### Scenario: Registered stack from anywhere

- **GIVEN** the stack `media` is registered
- **WHEN** the user runs `holo docker ls media` in any folder
- **THEN** holo lists the services of `media`

#### Scenario: Every stack by default

- **GIVEN** the stacks `a` and `b` are registered
- **WHEN** the user runs `holo docker config` in the folder of `b`
- **THEN** holo validates `a`, then `b`

#### Scenario: Unknown stack

- **GIVEN** the stacks `a` and `b` are registered
- **WHEN** the user runs `holo docker up a c`
- **THEN** holo fails with an error that names `c` and the registered names `a, b`, and runs no `docker` command

#### Scenario: Nothing registered

- **WHEN** the user runs `holo docker up` and no stack is registered
- **THEN** holo fails and says to create one with `holo stack new <name>` or register one with `holo stack add <name>`

## ADDED Requirements

### Requirement: Order of the infra stack

With no stack name, `holo docker up`, `config` and `ls` SHALL act on the registered stack `infra` before every other stack, and `holo docker down` SHALL act on it after every other stack. The other stacks SHALL keep name order. Stacks named on the command line SHALL keep the order given, also when one of them is `infra`.

#### Scenario: Up starts infra first

- **GIVEN** the stacks `apps`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker up`
- **THEN** holo deploys `infra`, then `apps`, then `media`

#### Scenario: Down stops infra last

- **GIVEN** the stacks `apps`, `infra` and `media` are registered
- **WHEN** the user runs `holo docker down`
- **THEN** holo stops `apps`, then `media`, then `infra`

#### Scenario: List with infra

- **GIVEN** the stack `apps` has `app/web` and the stack `infra` has `core/caddy`
- **WHEN** the user runs `holo docker ls`
- **THEN** stdout lists `infra/core/caddy` before `apps/app/web`

#### Scenario: Named stacks keep their order

- **GIVEN** the stacks `infra` and `media` are registered
- **WHEN** the user runs `holo docker down infra media`
- **THEN** holo stops `infra`, then `media`
