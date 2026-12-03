## MODIFIED Requirements

### Requirement: rclone failure message

When an rclone command fails, holo SHALL report the first error message, which names the cause, after its file (`<file>: <message>`) when rclone names one. An error on another file SHALL count as another error. When rclone logs other errors and holo has yet to show them, holo SHALL point to `-v`. Without an error message, holo SHALL report the last message of any level.

#### Scenario: A failed rclone command

- **GIVEN** rclone logs a failed folder creation, then a failed `chtimes` on that folder, then a notice
- **WHEN** the copy fails
- **THEN** the warning includes the folder creation error and says to run with `-v` to see every rclone message

#### Scenario: A failed upload at the debug log level

- **GIVEN** holo runs with `-v` and rclone logs a failed folder creation, then a failed `chtimes`
- **WHEN** the copy fails
- **THEN** holo shows both rclone messages as detail lines and warns about the folder creation error without a `-v` hint

#### Scenario: Two archives differ

- **GIVEN** rclone logs `md5 differ` for `apps/alpha.tar.zst`, then for `holo.tar.zst`
- **WHEN** `rclone check` fails
- **THEN** the warning includes `apps/alpha.tar.zst: md5 differ` and says to run with `-v` to see every rclone message
