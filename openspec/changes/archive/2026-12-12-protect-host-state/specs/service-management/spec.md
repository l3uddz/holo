# Spec Delta

## ADDED Requirements

### Requirement: Terminal interrupts while waiting for Docker

During `holo docker logs` and `holo docker exec`, holo SHALL wait for the Docker client to finish after SIGINT or SIGQUIT reaches the foreground process group. Holo SHALL return the client's exit code or 128 plus its terminating signal.

#### Scenario: Stop following logs

- **GIVEN** the Docker client handles SIGINT and exits successfully
- **WHEN** the user presses Ctrl-C while following logs
- **THEN** holo waits for the client's final output and exits with 0

#### Scenario: Interrupt exec without a terminal

- **GIVEN** the Docker client handles SIGQUIT and exits with 7
- **WHEN** the foreground group receives SIGQUIT during `holo docker exec -T web -- date`
- **THEN** holo waits and exits with 7
