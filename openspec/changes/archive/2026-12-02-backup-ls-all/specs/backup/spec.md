## ADDED Requirements

### Requirement: Run list layout

Each run line of `holo backup ls`, with or without `--remote` or `--all`, SHALL start with the start time of the run in UTC as `YYYY-MM-DD HH:MM UTC` and its age in parentheses: `just now` below one minute, else `<n>m ago`, `<n>h ago` or `<n>d ago` in the largest unit that fits. The run name SHALL follow, so it can be given to `verify`, `download` and `restore`. holo SHALL pad every column except the last to its widest cell, with two spaces between columns. The total line SHALL not be padded.

#### Scenario: Readable time

- **GIVEN** the run `20261202T030000Z` in `backup_dir`, and the time is 2026-12-02 06:00 UTC
- **WHEN** the user runs `holo backup ls`
- **THEN** its line starts with `2026-12-02 03:00 UTC (3h ago)  20261202T030000Z`

## MODIFIED Requirements

### Requirement: List runs

`holo backup ls` SHALL list readable runs in `backup_dir` on stdout, newest first. Each line SHALL give the start time, name, state (`complete`, `failed: <n>` or `incomplete`), count (`1 app` or `<n> apps`), size and modes. The size SHALL sum the archives for a finished run and the files for a partial run. Sizes SHALL use binary units with one decimal, or bytes below 1 KiB. holo SHALL warn about unreadable runs and continue the list.

#### Scenario: Runs listed

- **GIVEN** a complete run and an interrupted one
- **WHEN** the user runs `holo backup ls`
- **THEN** stdout lists both, and marks the interrupted one `incomplete`

#### Scenario: Unreadable run omitted

- **GIVEN** a readable run and a finished run folder without a manifest
- **WHEN** the user runs `holo backup ls`
- **THEN** holo warns that the list leaves out the unreadable run, prints the readable run and its total, and exits with 0
