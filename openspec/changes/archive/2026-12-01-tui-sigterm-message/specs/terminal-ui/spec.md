## MODIFIED Requirements

### Requirement: End a lost terminal session

While `holo tui` shows the screen or waits for Enter, it SHALL exit with a nonzero status within about one second on SIGHUP, SIGTERM, EOF or EIO on terminal input, or a failed terminal write. It SHALL stop any running Output pane process group and attempt to restore terminal settings, cursor, mouse capture, and the alternate screen. The error SHALL be `terminal session ended` on SIGHUP, EOF, EIO or a failed terminal write, and `received SIGTERM` when SIGTERM arrived without any of these.

#### Scenario: Terminal closes

- **WHEN** the terminal closes on the main screen, in a dialog, while an Output pane command runs, or while holo waits for Enter after a command uses the terminal
- **THEN** holo exits with an error without waiting for input or a screen change
- **AND** if a pane command runs, holo stops its process group even if it ignores SIGINT

#### Scenario: SIGTERM with the terminal open

- **WHEN** the TUI receives SIGTERM while the terminal remains open
- **THEN** holo restores the terminal and exits with the error `received SIGTERM`
- **AND** if a pane command runs, holo stops its process group
