# agent-guide Specification

## Purpose

Define what `holo agent` prints for a coding agent that works with holo: the overview, the rules, the topics and the facts of this host, built into the binary and without secrets.

## Requirements

### Requirement: Agent overview

`holo agent` without a topic SHALL print on stdout, in Markdown, an overview for a coding agent: the layout of stacks and services, the rules an agent must follow, how to find things, and the topics. It SHALL then print the facts of this host: the holo version, the configuration file, the preferences as `holo config list` shows them, the registered stacks as `holo stack ls` shows them, and the names of the variables stored with `holo env`. It SHALL exit with 0.

#### Scenario: Overview with host facts

- **GIVEN** a registered stack `apps`, and `holo env` holds `CLOUDFLARE_API_TOKEN`
- **WHEN** the user runs `holo agent`
- **THEN** stdout has the rules, the topics, `holo <version>`, the preference lines, the stack line of `apps`, and `CLOUDFLARE_API_TOKEN`, and holo exits with 0

#### Scenario: No stack yet

- **GIVEN** no registered stack
- **WHEN** the user runs `holo agent`
- **THEN** the host facts say that no stack is registered yet

### Requirement: No secrets in the agent output

`holo agent` SHALL never print the value of a variable stored with `holo env`, and SHALL run no Docker command.

#### Scenario: Stored token

- **GIVEN** `holo env` holds `CLOUDFLARE_API_TOKEN` with a value
- **WHEN** the user runs `holo agent`
- **THEN** stdout names `CLOUDFLARE_API_TOKEN` and does not contain its value or a masked form of it

### Requirement: Agent topics

`holo agent <topic>...` SHALL print each topic given, in that order, and no host facts. The topics SHALL be `stacks`, `services`, `overrides`, `routes`, `env`, `backup` and `update`. Each SHALL give the exact holo commands for its tasks, and end with the docs page for detail. An unknown topic SHALL fail with clap's error, which lists the topics.

#### Scenario: Two topics

- **WHEN** the user runs `holo agent services overrides`
- **THEN** stdout has the services topic, then the overrides topic, and holo exits with 0

#### Scenario: Unknown topic

- **WHEN** the user runs `holo agent nope`
- **THEN** holo fails with exit code 2, and the error lists the valid topics

### Requirement: Commands in the agent texts

Every holo command in the agent texts SHALL parse with the CLI of the same holo and name a built-in command.

#### Scenario: A renamed flag

- **GIVEN** a topic names a flag that holo no longer has
- **WHEN** the tests run
- **THEN** a test fails and names the command
