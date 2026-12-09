## ADDED Requirements

### Requirement: JSON output for read-only listing and status commands

The commands `holo config list`, `holo stack ls`, `holo docker ls`, `holo docker ps`, `holo backup ls` (local, `--remote`, and `--all`), `holo backup show`, `holo system btrfs status`, `holo system doctor`, and `holo plugin ls` SHALL accept `--json` and write valid JSON to stdout. They SHALL preserve their exit codes, keep stored `holo env` values out of JSON output (masking them in `backup show` rules and errors), and leave `holo env` without a `--json` flag.

#### Scenario: Machine-readable listings and empty arrays

- **WHEN** the user runs `holo config list --json`, `holo stack ls --json`, `holo docker ls --json`, `holo docker ps --json`, or `holo plugin ls --json`
- **THEN** stdout is a valid JSON array containing the structured entries (or `[]` when empty)
- **AND** default output without `--json` is unchanged

#### Scenario: Backup list and show JSON output

- **WHEN** the user runs `holo backup ls --json` (with or without `--remote` or `--all`) or `holo backup show --json`
- **THEN** stdout is a valid JSON object containing the runs or manifest details
- **AND** stored `holo env` values are masked in `backup show --json` exclusion rules and errors

#### Scenario: System status and doctor JSON output

- **WHEN** the user runs `holo system btrfs status --json` or `holo system doctor --json`
- **THEN** stdout is a valid JSON object containing the filesystem report or diagnostic checks
- **AND** `holo system doctor --json` exits with 1 when any check has status `fail` and 0 otherwise
- **AND** no stored `holo env` value appears in stdout
