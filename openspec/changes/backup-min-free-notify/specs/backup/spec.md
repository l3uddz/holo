# Spec Delta

## ADDED Requirements

### Requirement: Minimum free space

When `backup_min_free` is set, `holo backup create` SHALL work out the free space of `backup_dir` after the new run: the free space minus the estimate of the run, or minus 0 without an estimate. When that is less than `backup_min_free`, holo SHALL skip the backup before it stops any container. It SHALL warn with the three sizes, write no run, upload nothing, remove nothing, and exit with 1.

#### Scenario: Margin too small

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 150.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns `skipped the backup: backup_dir would have 70.0 GiB free after this run, less than backup_min_free 100.0 GiB. Free space, or lower backup_min_free`, stops no container, writes no run, and exits with 1

#### Scenario: Enough margin

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 300.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create`
- **THEN** the backup runs

#### Scenario: Run that cannot fit

- **GIVEN** `backup_min_free` is set, and the estimate is larger than the free space
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails with the error of the space check, not with a skip

### Requirement: Minimum free space in a dry run

When `backup_min_free` is set, `holo backup create --dry-run` SHALL print the free space left after the run next to the free space and the estimate. When the real run would skip, it SHALL warn `the run would be skipped` with the same sizes, and exit with 0.

#### Scenario: Dry run that would skip

- **GIVEN** `backup_min_free` is `100G`, `backup_dir` has 150.0 GiB free, and the estimate is 80.0 GiB
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints `70.0 GiB left after the run`, warns that the run would be skipped, and exits with 0
