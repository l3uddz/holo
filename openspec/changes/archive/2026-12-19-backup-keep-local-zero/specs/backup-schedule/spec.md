## ADDED Requirements

### Requirement: Zero local retention cleanup line

When `backup_keep_local` is `0` and local retention removes the local copy of the just-uploaded run, the `Cleanup` line of the Pushover end message SHALL read `removed local copy after upload` (when no older local runs were also removed) or `removed local copy and <N> older local run(s)` (plus ` and <M> remote run(s)` when remote runs were also removed). When the current run stays local, the existing `Cleanup` wording SHALL stay unchanged.

#### Scenario: Summary with zero local retention

- **GIVEN** `backup_keep_local` is `0` and a scheduled run saves `plex`, uploads and verifies it, and removes the local copy of the new run (with no older runs removed)
- **WHEN** the run ends
- **THEN** Pushover receives `Backup finished on <host>` whose `Cleanup` line is `<b>Cleanup</b> removed local copy after upload`
