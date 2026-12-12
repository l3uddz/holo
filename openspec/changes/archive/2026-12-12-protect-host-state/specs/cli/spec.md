# Spec Delta

## ADDED Requirements

### Requirement: Terminal interrupts during plugin execution

While a plugin runs, holo SHALL let the plugin handle SIGINT and SIGQUIT sent to the foreground process group and wait for it to finish. Holo SHALL return the plugin's exit code or 128 plus its terminating signal.

#### Scenario: A plugin cleans up after Ctrl-C

- **GIVEN** a plugin handles SIGINT by finishing cleanup and exiting with 7
- **WHEN** the user presses Ctrl-C
- **THEN** holo waits for cleanup and exits with 7
