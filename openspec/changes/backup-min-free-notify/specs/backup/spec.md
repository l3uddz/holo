# Spec Delta

## MODIFIED Requirements

### Requirement: Space check before a backup

Before it stops any container or writes any archive, `holo backup create` SHALL estimate the size of the new run from the newest healthy run in `backup_dir`: the size of its `holo.tar.zst` plus the size of each selected app's archive in it. When the free space of `backup_dir` is smaller than that estimate, holo SHALL fail, name both sizes, and write no run. When it has no earlier run to estimate from, holo SHALL note so and go on.

#### Scenario: Disk too small

- **GIVEN** the newest healthy run holds a 380.0 GiB archive of `plex`, and `backup_dir` has 200.0 GiB free
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails with an error that names 200.0 GiB free and about 380.0 GiB needed, stops no container, and writes no run

#### Scenario: Estimate in a dry run

- **GIVEN** an earlier healthy run in `backup_dir`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the estimated size of the run next to the free space of `backup_dir`

## ADDED Requirements

### Requirement: Minimum free space

After the space check passes and `backup_min_free` is set, holo SHALL subtract the estimate, or 0 without one, from the free space of `backup_dir`. When the result is less than `backup_min_free`, holo SHALL skip the backup before it stops any container. It SHALL warn with the free space, the estimate, the space left and the minimum, write no run, upload nothing, delete no run, and exit with 1. An equal result SHALL go on.

#### Scenario: Margin too small

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 150.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns `skipped the backup: backup_dir has 150.0 GiB free, the new run needs about 80.0 GiB, which would leave 70.0 GiB, less than backup_min_free 100.0 GiB. Free space, or lower backup_min_free`, stops no container, writes no run, and exits with 1

#### Scenario: First run

- **GIVEN** `backup_min_free` is `100G`, no earlier run, and `backup_dir` has 60.0 GiB free
- **WHEN** the user runs `holo backup create`
- **THEN** holo skips the backup, because 60.0 GiB is less than 100.0 GiB

#### Scenario: Enough margin

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 300.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create`
- **THEN** the backup runs

#### Scenario: Run that cannot fit

- **GIVEN** `backup_min_free` is set, and the estimate is larger than the free space
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails with the error of the space check, not with a skip

### Requirement: Minimum free space in a dry run

When `backup_min_free` is set, `holo backup create --dry-run` SHALL print the space left after the run next to the free space and the estimate. When the real run would skip, it SHALL warn `the run would be skipped` with the same sizes, list no containers to stop and no runs to upload or remove, and exit with 0 unless planning fails.

#### Scenario: Dry run that would skip

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 150.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints `70.0 GiB left after the run`, warns that the run would be skipped, lists no stop, upload or removal, and exits with 0
