# system-doctor Specification

## Purpose

Define what `holo system doctor` checks on a host, what it prints on stdout, and how it keeps secrets out of output and subprocesses.

## Requirements

### Requirement: Host diagnostic report

`holo system doctor` SHALL run read-only host checks (`docker`, `compose`, `config`, `env`, `data_dir`, `btrfs`, `stacks`, `rclone`, and `credentials`) without changing files, containers, or networks, and SHALL print aligned rows of `status`, `check`, and `detail` (`ok`, `warn`, `fail`, or `skip`) on stdout. Each subprocess probe SHALL time out after 10 seconds and report `fail`. It SHALL exit with 0 when no check fails and with 1 when one or more checks fail.

#### Scenario: Healthy host

- **GIVEN** `docker` and `docker compose` are available, `config.toml` sets `uid` and `gid`, `env.toml` has mode `0600`, `data_dir` and registered stacks exist, and `backup_remote` is unset
- **WHEN** the user runs `holo system doctor`
- **THEN** stdout prints aligned rows for each check with `ok` or `skip` statuses and holo exits with 0

#### Scenario: Hung diagnostic probe times out

- **GIVEN** `docker version` hangs indefinitely
- **WHEN** the user runs `holo system doctor`
- **THEN** holo terminates the hung probe after 10 seconds, prints `fail` for the `docker` check noting the timeout, and exits with 1

#### Scenario: Broken dependency or missing stack

- **GIVEN** the Docker daemon cannot be reached or a registered stack directory is missing
- **WHEN** the user runs `holo system doctor`
- **THEN** the affected check row shows `fail` and holo exits with 1

#### Scenario: Warnings do not fail exit code

- **GIVEN** `env.toml` is group-readable (mode `0644`) or only one Pushover credential is set, while all required checks pass
- **WHEN** the user runs `holo system doctor`
- **THEN** the affected check row shows `warn` with remediation guidance and holo exits with 0

### Requirement: Credential presence without secret exposure

The `env` and `credentials` checks of `holo system doctor` SHALL report only file permissions, variable counts, and known credential variable names (including `GITHUB_TOKEN` and `GH_TOKEN`), and SHALL never print any stored or environment secret value. Diagnostic subprocesses SHALL not receive stored `holo env` variables.

#### Scenario: Secret values stay out of output

- **GIVEN** `CLOUDFLARE_API_TOKEN`, `TUNNEL_TOKEN`, and `GITHUB_TOKEN` are stored in `env.toml` with secret values
- **WHEN** the user runs `holo system doctor`
- **THEN** stdout names `CLOUDFLARE_API_TOKEN`, `TUNNEL_TOKEN`, and `GITHUB_TOKEN` under `credentials`
- **AND** neither stdout nor stderr contains any part of their secret values
