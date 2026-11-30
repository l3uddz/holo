## ADDED Requirements

### Requirement: Private data directories

When holo creates a missing bind-mount directory inside `data_dir`, it SHALL create that directory, and each parent directory it has to make, with mode `0750`. The umask may only narrow that mode. A default ACL on the parent still applies, but grants named users and groups no more than read and enter. A setgid bit on the parent SHALL pass to the new directory as usual. holo SHALL not change the mode of a path that already exists.

#### Scenario: New directories are private

- **GIVEN** the umask `002` and a missing bind source `/opt/app/config`
- **WHEN** the user runs `holo docker up`
- **THEN** `/opt/app` and `/opt/app/config` have mode `0750`

#### Scenario: Existing directories keep their mode

- **GIVEN** `/opt/app` exists with mode `0755`
- **WHEN** the user runs `holo docker up` with a bind source `/opt/app`
- **THEN** `/opt/app` keeps mode `0755`

#### Scenario: Setgid parent

- **GIVEN** `data_dir` has the setgid bit
- **WHEN** holo creates a directory in it
- **THEN** the new directory has the setgid bit too, and otherwise mode `0750`
