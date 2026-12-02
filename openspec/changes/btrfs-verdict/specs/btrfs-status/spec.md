## MODIFIED Requirements

### Requirement: Balance verdict

The slack SHALL be data allocated minus data used, and space SHALL be low when unallocated space is below 10 % of the filesystem size. When space is low and the slack is at least 1 GiB, the verdict SHALL be `unallocated space is low; a balance can return <slack> of unused data chunks`. When space is low and the slack is smaller, it SHALL be `the filesystem is nearly full; a balance would not help`. Otherwise it SHALL be `no balance needed`.

#### Scenario: Mostly empty chunks

- **GIVEN** a 20 GiB filesystem with 1 GiB unallocated, and 16 GiB of data chunks allocated with 10 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `verdict  unallocated space is low; a balance can return 6.0 GiB of unused data chunks`

#### Scenario: Unused chunks with plenty of space

- **GIVEN** a 256 GiB filesystem with 247 GiB unallocated, and 7 GiB of data chunks allocated with 2 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `verdict  no balance needed`

#### Scenario: Full chunks

- **GIVEN** a 20 GiB filesystem with 1 GiB unallocated, and 16 GiB of data chunks allocated with 15.5 GiB used
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `verdict  the filesystem is nearly full; a balance would not help`
