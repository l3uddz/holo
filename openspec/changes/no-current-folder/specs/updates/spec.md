# Spec Delta

## MODIFIED Requirements

### Requirement: Update managed template files

After the plugins, `holo update` SHALL check each service of each registered stack whose `compose.yml` is managed. When the recorded version is older than the template's in this holo and the body matches its checksum, it SHALL rewrite the file for the recorded service name, log the change, and say to run `holo docker up <stack>`. It SHALL run no `docker` command, and never change `compose.local.yml`, `.disabled`, or an unmanaged file.

#### Scenario: Older template version

- **GIVEN** a stack registered as `main` whose `core/dockflare/compose.yml` is a managed Dockflare file at version 0, unchanged since holo wrote it, next to a `compose.local.yml`
- **WHEN** the user runs `holo update`
- **THEN** holo rewrites it at the current version, leaves `compose.local.yml` unchanged, says to run `holo docker up main`, and exits with 0

#### Scenario: File without a header

- **GIVEN** a registered stack whose `core/dockflare/compose.yml` has no `# holo-template:` first line
- **WHEN** the user runs `holo update`
- **THEN** holo leaves the file unchanged and prints no row for it in `--check`

