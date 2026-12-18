## MODIFIED Requirements

### Requirement: Only listed repositories during an update

`holo update` SHALL read only repositories that a managed file records and that are in `template_repos`, each at most once per run, comparing names without regard to ASCII case. For an unlisted repository, it SHALL send no request, log a warning saying how to add it, leave the file alone, and keep the exit code. For `holo.local/templates`, holo SHALL skip it even if listed, warn that it is a local render without suggesting adding it, and show `repository not listed` in `--check`.

#### Scenario: Repository removed from the list

- **GIVEN** `apps/notes` comes from `example/templates`, which is no longer in `template_repos`
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to `example/templates`, warns that it does not update `apps/notes`, and exits with 0

#### Scenario: No file from a repository

- **GIVEN** no managed file records a repository
- **WHEN** the user runs `holo update`
- **THEN** holo sends no request to any template repository

#### Scenario: Locally rendered service in an update or check

- **GIVEN** `apps/plex` comes from `holo.local/templates`, whether or not `holo.local/templates` appears in `template_repos`
- **WHEN** the user runs `holo update` or `holo update --check`
- **THEN** holo sends no request for `holo.local/templates`, leaves `apps/plex` unchanged, and exits with 0
- **AND** `holo update` logs a warning that `holo.local/templates` is a local template render without suggesting `holo config set template_repos`
- **AND** `holo update --check` shows `repository not listed` for `apps/plex`
