## MODIFIED Requirements

### Requirement: Backup retention preferences

`backup_keep_local` SHALL be a whole number from 0 to 1000 (default `1`), and `backup_keep_remote` SHALL be a whole number from 1 to 1000 (default `14`). Setting `backup_keep_local` to `0` while `backup_remote` is unset, or unsetting `backup_remote` while `backup_keep_local` is `0`, SHALL save the change and log a warning that `holo backup create` requires `backup_remote` while `backup_keep_local` is `0`.

#### Scenario: Keep more runs

- **WHEN** the user runs `holo config set backup_keep_local 5`
- **THEN** `holo config get backup_keep_local` prints `5`

#### Scenario: Zero local runs with remote set

- **GIVEN** `backup_remote` is set to `holo_backup:`
- **WHEN** the user runs `holo config set backup_keep_local 0`
- **THEN** `holo config get backup_keep_local` prints `0` and stderr logs no warning

#### Scenario: Zero local runs without remote warns

- **GIVEN** `backup_remote` is not set
- **WHEN** the user runs `holo config set backup_keep_local 0`
- **THEN** holo saves `0` and logs a warning that `backup_remote` is required for `holo backup create` while `backup_keep_local` is `0`

#### Scenario: Unsetting backup_remote while backup_keep_local is 0 warns

- **GIVEN** `backup_remote` is `holo_backup:` and `backup_keep_local` is `0`
- **WHEN** the user runs `holo config unset backup_remote`
- **THEN** holo removes `backup_remote` and logs a warning that `backup_remote` is required for `holo backup create` while `backup_keep_local` is `0`

#### Scenario: Zero runs

- **WHEN** the user runs `holo config set backup_keep_remote 0` or `holo config set backup_keep_local many`
- **THEN** holo fails with an error naming the valid range (`1 to 1000` for `backup_keep_remote`, `0 to 1000` for `backup_keep_local`), and leaves the file unchanged
