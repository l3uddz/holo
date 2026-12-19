# Spec Delta

## MODIFIED Requirements

### Requirement: Interrupted remote commands

On a caught SIGINT, SIGTERM or SIGHUP (preserving signals already ignored by the parent), holo SHALL send the signal to rclone's process group, wait for it, stop the check before an upload between archives and between reads, start no later upload or deletion, and exit with 130, in `holo backup create`, `upload` and `download`. A second signal SHALL send SIGKILL to rclone's process group and exit at once.

#### Scenario: Signal during a download

- **WHEN** the user presses Ctrl-C during `holo backup download`
- **THEN** rclone stops, the folder stays `<run>.partial`, and holo exits with 130

#### Scenario: Second signal during a stuck remote transfer

- **GIVEN** `holo backup upload` received a first SIGINT and rclone has not exited yet
- **WHEN** a second SIGINT arrives
- **THEN** holo sends SIGKILL to rclone's process group and exits at once with 130

#### Scenario: Inherited SIGHUP ignore during remote upload

- **GIVEN** `holo backup upload` is started with `SIGHUP` ignored (such as under `nohup`)
- **WHEN** `SIGHUP` arrives during the upload
- **THEN** holo ignores `SIGHUP` and finishes the upload normally

#### Scenario: Signal after a written backup

- **GIVEN** `holo backup create` wrote its run and `backup_remote` is set
- **WHEN** a signal stops the upload or retention
- **THEN** holo warns `! upload interrupted; run holo backup upload to finish it` and exits with 130

#### Scenario: Signal during the check before an upload

- **WHEN** the user presses Ctrl-C while holo checks the archives of a run before its upload
- **THEN** holo stops reading the archives, uploads nothing of that run, keeps every local run, and exits with 130
