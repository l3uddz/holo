## MODIFIED Requirements

### Requirement: Reclaim setting

The `reclaim` line SHALL show `not supported by this kernel` when the data `bg_reclaim_threshold` file does not exist. Otherwise it SHALL show `dynamic` when `dynamic_reclaim` is 1, whatever the threshold, because the kernel then shows the threshold it calculates. Otherwise it SHALL show `on at <n>%` when the threshold is above 0, and `off` when it is 0. When `periodic_reclaim` is 1 and reclaim is not off, the line SHALL end with `, periodic`.

#### Scenario: Reclaim off

- **GIVEN** `bg_reclaim_threshold` and `dynamic_reclaim` are 0
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `reclaim  off`

#### Scenario: Periodic reclaim

- **GIVEN** `bg_reclaim_threshold` is 50 and `periodic_reclaim` is 1
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `reclaim  on at 50%, periodic`

#### Scenario: Dynamic reclaim with a calculated threshold

- **GIVEN** `dynamic_reclaim` is 1 and `bg_reclaim_threshold` shows 40
- **WHEN** the user runs `holo system btrfs status`
- **THEN** stdout shows `reclaim  dynamic`
