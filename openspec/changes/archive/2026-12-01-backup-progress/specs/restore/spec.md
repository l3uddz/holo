# Spec Delta

## ADDED Requirements

### Requirement: Extract progress

While holo extracts an app's archive, it SHALL show the progress line of the `backup` capability, counting the archive bytes that holo has fed to the helper, with the archive's size in the manifest as the exact total.

#### Scenario: Restore of a large app

- **GIVEN** a run whose archive of `plex` is 38.2 GiB
- **WHEN** the user runs `holo restore <run> --apps plex` on a terminal
- **THEN** a progress line under `→ extracting plex` shows `of 38.2 GiB`, the speed and the time left, and disappears before `✓ restored plex`
