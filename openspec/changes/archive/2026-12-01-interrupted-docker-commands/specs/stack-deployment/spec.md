## ADDED Requirements

### Requirement: Interrupted Docker deployment commands

During `holo docker up`, `down` or `config`, SIGINT, SIGTERM or SIGHUP SHALL stop holo at the next safe point. Holo SHALL send the signal once to the active Docker command and wait for it to exit. It SHALL write `interrupted by <signal>` to stderr and exit with 128 plus the signal number. An interrupted step SHALL start no fallback or later Docker step. A second signal SHALL force the active Docker command to stop and end holo at once.

#### Scenario: Ctrl-C interrupts a running Compose command

- **WHEN** the terminal sends SIGINT to holo during a Compose command
- **THEN** the Compose command receives one SIGINT and can stop normally
- **AND** holo waits for it to exit, writes `interrupted by SIGINT` to stderr, and exits with 130

#### Scenario: A signal targets holo alone

- **WHEN** SIGTERM or SIGHUP is sent to holo's PID during a Docker command
- **THEN** holo sends the signal to the Docker command and waits for it to exit
- **AND** holo writes `interrupted by SIGTERM` and exits with 143 for SIGTERM, or writes `interrupted by SIGHUP` and exits with 129 for SIGHUP

#### Scenario: A service listing or route inspection is interrupted

- **GIVEN** the stack has generated auto, labels and ingress files
- **WHEN** a signal interrupts a service listing or a route inspection
- **THEN** holo starts no fallback listing or later Docker command
- **AND** the three files keep their original bytes and the staged auto file from this run is gone

#### Scenario: Interrupted before or after the containers change

- **GIVEN** `holo docker up` or `down` has replaced the stack's generated files
- **WHEN** a signal interrupts it before Compose starts to change the containers, such as during `pull`
- **THEN** holo puts back the generated files as they were before the command
- **AND** when the signal arrives once `docker compose up -d` or `down` has started, holo keeps the new files, because they describe what Docker runs

#### Scenario: A second signal arrives during shutdown

- **GIVEN** the active Docker command is still running after the first signal
- **WHEN** holo receives a second signal
- **THEN** holo force-stops the active Docker command and exits at once
