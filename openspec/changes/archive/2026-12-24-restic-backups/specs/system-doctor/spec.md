## ADDED Requirements

### Requirement: Restic diagnostic check

`holo system doctor` SHALL include a read-only `restic` check. When `backup_remote` is unset, `RESTIC_PASSWORD` is unset, and `<backup_dir>/repo` does not exist, it SHALL report `skip`. Otherwise it SHALL run `restic version` with the 10-second probe timeout, reporting `ok` for `0.18.0` or newer, `warn` when missing or older than `0.18.0` (with install/upgrade guidance), and `fail` on timeout or unexpected error.

#### Scenario: Healthy restic 0.18 or newer

- **GIVEN** `RESTIC_PASSWORD` is set and `restic 0.18.0` is on `PATH`
- **WHEN** the user runs `holo system doctor`
- **THEN** stdout includes an `ok` row for `restic` showing its version

#### Scenario: Missing or outdated restic warns when backups are configured

- **GIVEN** `backup_remote` is set and `restic` is missing from `PATH` or reports `0.17.3` while all required Docker checks pass
- **WHEN** the user runs `holo system doctor`
- **THEN** the `restic` row shows `warn` naming `0.18.0` and holo exits with 0

#### Scenario: Backups not configured skips restic check

- **GIVEN** `backup_remote` is unset, `RESTIC_PASSWORD` is unset, and `<backup_dir>/repo` does not exist
- **WHEN** the user runs `holo system doctor`
- **THEN** the `restic` row shows `skip`

## MODIFIED Requirements

### Requirement: Host diagnostic report

`holo system doctor` SHALL run read-only host checks (`docker`, `compose`, `config`, `env`, `data_dir`, `btrfs`, `btrfs_nocow`, `stacks`, `restic`, `rclone`, and `credentials`) without changing files, containers, or networks, printing aligned rows of `status`, `check`, and `detail` (`ok`, `warn`, `fail`, or `skip`) on stdout. Each subprocess probe SHALL time out after 10 seconds and report `fail`. It SHALL exit with 0 when no check fails and 1 otherwise.

#### Scenario: Healthy host

- **GIVEN** `docker`, `docker compose`, and `restic 0.18.0` are available, `config.toml` sets `uid` and `gid`, `env.toml` has mode `0600`, `data_dir` and registered stacks exist, and `backup_remote` is unset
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

The `env` and `credentials` checks of `holo system doctor` SHALL report only file permissions, variable counts, and known credential variable names (including `GITHUB_TOKEN`, `GH_TOKEN`, and `RESTIC_PASSWORD`), and SHALL never print any stored or environment secret value. Diagnostic subprocesses SHALL not receive stored `holo env` variables.

#### Scenario: Secret values stay out of output

- **GIVEN** `CLOUDFLARE_API_TOKEN`, `TUNNEL_TOKEN`, `GITHUB_TOKEN`, and `RESTIC_PASSWORD` are stored in `env.toml` with secret values
- **WHEN** the user runs `holo system doctor`
- **THEN** stdout names `CLOUDFLARE_API_TOKEN`, `TUNNEL_TOKEN`, `GITHUB_TOKEN`, and `RESTIC_PASSWORD` under `credentials`
- **AND** neither stdout nor stderr contains any part of their secret values
