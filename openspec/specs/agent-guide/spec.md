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

### Requirement: Commands in the agent texts

Every holo command in the agent texts, including the guidance block that `holo agent init` writes, SHALL parse with the CLI of the same holo and name a built-in command.

#### Scenario: A renamed flag

- **GIVEN** a topic names a flag that holo no longer has
- **WHEN** the tests run
- **THEN** a test fails and names the command

#### Scenario: The guidance block

- **GIVEN** the guidance block names a holo command that does not parse
- **WHEN** the tests run
- **THEN** a test fails and names the command

### Requirement: Branch rule in the overview

The rules in the overview of `holo agent` SHALL say that holo acts only on the registered stack folders that `holo stack ls` shows, so changes go on a branch in that checkout and not in a git worktree. They SHALL say to ask the user before running `holo agent init` when holo suggests it.

#### Scenario: Branch rule

- **WHEN** the user runs `holo agent`
- **THEN** stdout says to make changes on a branch in the checkout that `holo stack ls` shows, not in a git worktree, and to ask the user before `holo agent init`

### Requirement: Network decision guidance for coding agents

`holo agent networks` SHALL print Markdown guidance explaining per-stack network isolation, per-stack `--internal` ingress networks, and cross-stack link networks (`holo.networks`). It SHALL state when to keep services in one stack, when to separate stacks, when to use `holo.networks`, and when to ask the user first.

#### Scenario: Choosing a stack and link networks

- **WHEN** the user or an agent runs `holo agent networks`
- **THEN** stdout tells the agent to keep sibling services in the same stack without manual `networks:`
- **AND** stdout tells the agent to ask the user which stack a new service belongs in when multiple non-infra stacks exist or isolation matters
- **AND** stdout tells the agent to ask the user before adding `holo.networks` across stacks, naming both services, both stacks, and the link name
- **AND** stdout tells the agent to ask which `holo.ingress` kind a new service needs and never to set `caddy_ingress_network` or attach ingress networks by hand
- **AND** stdout ends with `https://l3uddz.github.io/holo/networks.html`

### Requirement: Backup topic covers Restic workflow

`holo agent backup` SHALL explain Restic backups: `RESTIC_PASSWORD` in `holo env` (with an offline copy), static `restic >= 0.18.0`, direct-to-remote streaming when `backup_keep_local = 0`, local repo + `restic copy` when `backup_keep_local >= 1`, GFS retention keys, `holo backup prune`, direct remote `show`, `verify`, `rm`, and `restore --remote`, and scheduled verification (`backup_verify_days`, `backup_verify_data`).

#### Scenario: Backup topic documents Restic workflow

- **WHEN** a user or coding agent runs `holo agent backup`
- **THEN** stdout describes `RESTIC_PASSWORD`, static `restic` 0.18.0+, direct-to-remote `backup_keep_local = 0`, GFS retention keys, `holo backup prune`, `backup_verify_days`, `backup_verify_data`, and `holo restore <run> <service> --remote`, and omits removed `holo backup download` commands
