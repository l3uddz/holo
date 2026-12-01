# Spec Delta

## ADDED Requirements

### Requirement: Progress line

During a long step, holo SHALL show one progress line under the step. It gives the bytes done, ` of <total>` when holo knows the total (`~<total>` for an estimate), the speed over about the last ten seconds, and `about <time> left` when the total and the speed are known. Sizes SHALL use the units of `holo backup ls`. The progress line SHALL never show at the debug log level, or in a dry run.

#### Scenario: Known total

- **GIVEN** an archive of 38.2 GiB, of which holo has handled 12.4 GiB at 480 MiB/s
- **WHEN** the progress line updates
- **THEN** it reads `12.4 GiB of 38.2 GiB · 480.0 MiB/s · about 0:54 left`

#### Scenario: Estimate passed

- **GIVEN** an estimated total of 10.0 GiB
- **WHEN** the bytes done pass 10.0 GiB
- **THEN** the line shows the bytes done and the speed, without a total or a time left

### Requirement: Progress on a terminal and in logs

When stderr is a terminal, holo SHALL redraw the progress line in place at most five times a second, SHALL erase it before it writes any other log line and draw it again after, and SHALL erase it when the step ends. When stderr is not a terminal, holo SHALL print the progress text as a detail line every 30 seconds, starting 30 seconds after the step starts.

#### Scenario: Scheduled run

- **GIVEN** a scheduled `holo backup create` whose log goes to the journal
- **WHEN** archiving an app takes two minutes
- **THEN** the journal holds about four progress detail lines under `→ archiving <app>`, and no control characters

#### Scenario: Warning during progress

- **GIVEN** a progress line on a terminal
- **WHEN** holo logs a warning during the step
- **THEN** the warning appears on its own line, and the progress line continues below it

### Requirement: Archive progress

While holo archives an app, the progress line SHALL count the compressed bytes that holo has written. Its total SHALL be an estimate: the size of that app's complete archive in the newest healthy run in `backup_dir`. Without such a run, the line SHALL show the bytes done and the speed only.

#### Scenario: First backup of an app

- **GIVEN** no earlier run in `backup_dir` holds an archive of `plex`
- **WHEN** holo archives `plex`
- **THEN** the progress line shows the bytes done and the speed, without a total

#### Scenario: Later backup

- **GIVEN** the newest healthy run holds a 38.2 GiB archive of `plex`
- **WHEN** holo archives `plex`
- **THEN** the progress line shows `of ~38.2 GiB`
