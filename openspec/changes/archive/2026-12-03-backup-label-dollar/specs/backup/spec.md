## MODIFIED Requirements

### Requirement: Exclusions

holo SHALL leave out of an app's archive the paths that match the union of the `exclude` list in `<stack>/<name>/backup.toml`, the lines of the label `holo.backup.exclude` as the container gets them, and each `--exclude`. Patterns SHALL use `.gitignore` syntax relative to the app's folder. An excluded folder SHALL stay in the archive as an empty folder. holo SHALL reject an invalid pattern before any snapshot or stop, and record each pattern with its source in the manifest.

#### Scenario: Patterns from three places

- **GIVEN** `media/plex/backup.toml` with `exclude = ["Cache/"]`, the label `holo.backup.exclude: "*.log"` on the `plex` service, and `--exclude Transcode/`
- **WHEN** the user runs `holo backup create plex --exclude Transcode/`
- **THEN** `apps/plex.tar.zst` holds the `Cache/` and `Transcode/` folders empty, and no `.log` file

#### Scenario: Pattern without a slash

- **GIVEN** the pattern `*.tmp`
- **WHEN** holo backs up an app with `a.tmp` and `x/y/b.tmp`
- **THEN** the archive holds neither file

#### Scenario: Dollar sign in an exclude label

- **GIVEN** the label `holo.backup.exclude: "/$$RECYCLE.BIN/"` on a service that binds the app folder, which holds `$RECYCLE.BIN/sample`
- **WHEN** the user runs `holo backup create`
- **THEN** the archive holds `$RECYCLE.BIN` as an empty folder without `sample`, and the manifest records the pattern `/$RECYCLE.BIN/`

