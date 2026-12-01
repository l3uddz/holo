# Spec Delta

## ADDED Requirements

### Requirement: Progress line

During a long step, holo SHALL show progress. It gives the bytes done, ` of <total>` when holo knows the total (`~<total>` for an estimate), the speed over about the last ten seconds, and `about <time> left` when the total and the speed are known. Sizes SHALL use the units of `holo backup ls`. The progress line SHALL never show at the debug log level, or in a dry run.

#### Scenario: Known total

- **GIVEN** an archive of 38.2 GiB, of which holo has handled 12.4 GiB at 480 MiB/s
- **WHEN** the progress line updates
- **THEN** it reads `12.4 GiB of 38.2 GiB · 480.0 MiB/s · about 0:54 left`

#### Scenario: Estimate passed

- **GIVEN** an estimated total of 10.0 GiB
- **WHEN** the bytes done pass 10.0 GiB
- **THEN** the line shows the bytes done and the speed, without a total or a time left

#### Scenario: Parallel archives

- **GIVEN** holo starts archiving `plex`, then starts archiving `photos` while `plex` is still running
- **WHEN** both archives are still running
- **THEN** a terminal shows one line starting with `plex: `, and a journal shows a line per reporting interval for each archive, starting with `plex: ` and `photos: ` respectively
- **WHEN** `plex` finishes
- **THEN** the terminal switches to `photos`, and both outputs continue reporting `photos` without a label until it finishes

### Requirement: Progress on a terminal and in logs

On a terminal, holo SHALL update one line for the oldest running step at most five times a second and clear it when all steps end. Holo SHALL erase and redraw it around other log lines. Without a terminal, holo SHALL log a detail line for each step every 30 seconds, starting 30 seconds after that step starts. While steps overlap, each progress line SHALL start with the app or run name followed by `: `.

#### Scenario: Scheduled run

- **GIVEN** a scheduled `holo backup create` whose log goes to the journal
- **WHEN** archiving an app takes two minutes
- **THEN** the journal holds about four progress detail lines under `→ archiving <app>`, and no control characters

#### Scenario: Warning during progress

- **GIVEN** a progress line on a terminal
- **WHEN** holo logs a warning during the step
- **THEN** the warning appears on its own line, and the progress line continues below it

### Requirement: Space check before a backup

Before it stops any container or writes any archive, `holo backup create` SHALL estimate the size of the new run from the newest healthy run in `backup_dir`: the size of its `holo.tar.zst` plus the size of each selected app's archive in it. When the free space of `backup_dir` is smaller than that estimate, holo SHALL fail, name both sizes, and write no run. When it has no earlier run to estimate from, holo SHALL note so and go on.

#### Scenario: Disk too small

- **GIVEN** the newest healthy run holds a 380.0 GiB archive of `plex`, and `backup_dir` has 200.0 GiB free
- **WHEN** the user runs `holo backup create`
- **THEN** holo fails with an error that names 200.0 GiB free and about 380.0 GiB needed, stops no container, and writes no run

#### Scenario: Estimate in a dry run

- **GIVEN** an earlier healthy run in `backup_dir`
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the estimated size of the run next to the free space of `backup_dir`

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
