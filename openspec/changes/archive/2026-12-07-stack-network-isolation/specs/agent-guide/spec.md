## ADDED Requirements

### Requirement: Network decision guidance for coding agents

`holo agent networks` SHALL print Markdown guidance explaining per-stack network isolation, per-stack `--internal` ingress networks, and cross-stack link networks (`holo.networks`). It SHALL state when to keep services in one stack, when to separate stacks, when to use `holo.networks`, and when to ask the user first.

#### Scenario: Choosing a stack and link networks

- **WHEN** the user or an agent runs `holo agent networks`
- **THEN** stdout tells the agent to keep sibling services in the same stack without manual `networks:`
- **AND** stdout tells the agent to ask the user which stack a new service belongs in when multiple non-infra stacks exist or isolation matters
- **AND** stdout tells the agent to ask the user before adding `holo.networks` across stacks, naming both services, both stacks, and the link name
- **AND** stdout tells the agent to ask which `holo.ingress` kind a new service needs and never to set `caddy_ingress_network` or attach ingress networks by hand
- **AND** stdout ends with `https://l3uddz.github.io/holo/networks.html`

## MODIFIED Requirements

### Requirement: Agent topics

`holo agent <topic>...` SHALL print each topic given, in that order, and no host facts. The topics SHALL be `stacks`, `services`, `networks`, `overrides`, `routes`, `env`, `backup` and `update`. Each SHALL give the exact holo commands for its tasks, and end with the docs page for detail. An unknown topic SHALL fail with clap's error, which lists the topics.

#### Scenario: Two topics

- **WHEN** the user runs `holo agent services overrides`
- **THEN** stdout has the services topic, then the overrides topic, and holo exits with 0

#### Scenario: Networks topic

- **WHEN** the user runs `holo agent networks`
- **THEN** stdout has the networks topic and no host facts, and holo exits with 0

#### Scenario: Unknown topic

- **WHEN** the user runs `holo agent nope`
- **THEN** holo fails with exit code 2, and the error lists the valid topics including `networks`
