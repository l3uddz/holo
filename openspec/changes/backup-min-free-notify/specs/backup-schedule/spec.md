# Spec Delta

## MODIFIED Requirements

### Requirement: Scheduled command

The service SHALL be `Type=oneshot` and run the absolute path of the running holo binary with `backup create --scheduled`. It SHALL set the `PATH` that holo had and `HOLO_CONFIG` to the absolute path of the config file holo loaded, quoted and escaped as systemd needs, so that spaces and `%` stay literal. holo SHALL refuse a value with a newline, and a holo path with a quote, a backslash or a control character, before it changes any file.

#### Scenario: Service command

- **GIVEN** holo runs from `/home/alice/.local/bin/holo` with the config file `/home/alice/.config/holo/config.toml`
- **WHEN** the user runs `holo backup schedule daily`
- **THEN** the service has `ExecStart=/home/alice/.local/bin/holo backup create --scheduled` and `HOLO_CONFIG=/home/alice/.config/holo/config.toml`

#### Scenario: Relative config path

- **GIVEN** the user started holo with `HOLO_CONFIG=holo.toml` in `/srv/admin`
- **WHEN** the user runs `holo backup schedule daily`
- **THEN** the service sets `HOLO_CONFIG=/srv/admin/holo.toml`

### Requirement: Show the schedule

`holo backup schedule show` SHALL print to stdout the schedule (`daily 03:00`, `weekly sun 03:00`, or `off`), the next run time, the start time and result of the last run, and `notify: pushover` or `notify: off`. The last run SHALL show `running` while the service is active, `success` when it ended with the systemd result `success`, `failed` for any other result, and `-` when no run has ended or systemd gives an unknown value.

#### Scenario: Last run failed

- **GIVEN** a daily schedule whose last run ended with the systemd result `exit-code`
- **WHEN** the user runs `holo backup schedule show`
- **THEN** stdout shows `daily 03:00`, the next run time, and the last run with `failed`, and holo exits with 0

#### Scenario: No run yet

- **GIVEN** a schedule set a minute ago
- **WHEN** the user runs `holo backup schedule show`
- **THEN** the last run shows as `-`

#### Scenario: No schedule

- **WHEN** the user runs `holo backup schedule show` and no timer file exists
- **THEN** stdout shows `off`

## ADDED Requirements

### Requirement: Schedule from an older holo

When `backup_notify` is set and the service file's command lacks `--scheduled`, `holo backup schedule show` SHALL note on stderr that the schedule was set by an older holo and sends no notifications, and name the command that sets it again.

#### Scenario: Old service file

- **GIVEN** `backup_notify` is `pushover`, and the service runs `holo backup create`
- **WHEN** the user runs `holo backup schedule show`
- **THEN** stderr says to run `holo backup schedule daily` or `weekly` again

### Requirement: Scheduled notifications

When `backup_notify` is `pushover` and holo runs `backup create --scheduled`, holo SHALL send a Pushover message when the run starts and another when it ends. It SHALL read the credentials from the `holo env` variables `PUSHOVER_APP_TOKEN` and `PUSHOVER_USER_KEY`. A `holo backup create` without `--scheduled` SHALL send no message.

#### Scenario: Manual run

- **GIVEN** `backup_notify` is `pushover`
- **WHEN** the user runs `holo backup create`
- **THEN** holo sends no notification

#### Scenario: Scheduled run

- **GIVEN** `backup_notify` is `pushover` and both variables are set
- **WHEN** the timer runs `holo backup create --scheduled` on the host `server1`
- **THEN** Pushover receives `Backup started on server1`, and then `Backup finished on server1` with the summary

### Requirement: Notification messages

The start message SHALL name the run and the apps. The end message SHALL be titled `Backup finished`, `failed`, `skipped` or `interrupted on <host>`. It SHALL give the run and its duration, the apps and the run size, the failed apps, the upload result, the runs removed, and the free space of `backup_dir`. holo SHALL cut a body over 1,024 characters and end it with `…`. Failed, skipped and interrupted messages SHALL use priority 1, and the others 0.

#### Scenario: Failed app

- **GIVEN** a scheduled run in which `plex` fails
- **WHEN** the run ends
- **THEN** Pushover receives `Backup failed on <host>` at priority 1, and its body names `plex`

#### Scenario: Skipped run

- **GIVEN** a scheduled run that `backup_min_free` skips
- **WHEN** holo skips it
- **THEN** Pushover receives `Backup skipped on <host>` at priority 1, with the three sizes

### Requirement: Notification failures

A notification that holo cannot send SHALL only cause a warning that names neither the URL nor the credentials. It SHALL never change the result of the backup. When `backup_notify` is set but a credential variable is missing, holo SHALL warn once, say to set it with `holo env set`, and go on.

#### Scenario: Pushover unreachable

- **GIVEN** a scheduled run, and Pushover does not answer
- **WHEN** holo sends the start message
- **THEN** holo warns that it could not send the notification after at most 10 seconds, and the backup runs and exits as without notifications

### Requirement: Notification secrets

holo SHALL send the token and the user key only in the body of a POST to `https://api.pushover.net`, without following redirects. They SHALL never appear in a URL, a log line, an error, or a file that holo writes.

#### Scenario: Redirect

- **GIVEN** the Pushover API answers with a redirect
- **WHEN** holo sends a message
- **THEN** holo does not follow it, and warns that the notification failed

### Requirement: Test notification

When `backup_notify` is set, `holo backup schedule daily` and `weekly` SHALL send a test message before they change any file. When the test fails, the command SHALL fail with the reason and change no file.

#### Scenario: Wrong token

- **GIVEN** `backup_notify` is `pushover` and `PUSHOVER_APP_TOKEN` is wrong
- **WHEN** the user runs `holo backup schedule daily`
- **THEN** holo fails, says that the test notification failed, and the old schedule stays as it was
