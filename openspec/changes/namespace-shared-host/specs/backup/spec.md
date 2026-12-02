## MODIFIED Requirements

### Requirement: Helper container

holo SHALL archive and unpack app data in a container that runs holo's own binary as root: `docker run --rm -i --pull never --log-driver none --network none --read-only --user 0:0 --cap-drop ALL --security-opt no-new-privileges` with only the capabilities the step needs, from a local image that holo makes with `docker import` from an empty archive when it is missing.
holo SHALL use `--mount type=bind` with quoted source and target fields for every helper bind so Docker rejects a missing source.

#### Scenario: First run

- **GIVEN** no image `holo-helper:empty`
- **WHEN** the user runs `holo backup create`
- **THEN** holo runs `docker import` once to make it, and pulls no image

#### Scenario: App folder disappears after planning

- **GIVEN** a healthy run holds the app's data and `backup_keep_local` is 1
- **WHEN** the app folder disappears after planning and before the backup helper starts
- **THEN** the app fails, the folder remains absent, and holo keeps the earlier run

#### Scenario: Helper left by a killed run

- **GIVEN** a running container labelled `holo.helper=1` and `holo.helper.uid` with the user's own ID
- **WHEN** the user runs `holo backup create` or `holo restore`
- **THEN** holo kills it with a note before it starts

#### Scenario: Binary that can't run in the helper

- **GIVEN** a holo binary that needs shared libraries
- **WHEN** the helper container fails to start it
- **THEN** holo fails and says to use the static release binary

## ADDED Requirements

### Requirement: Helper owner

Each helper SHALL carry the labels `holo.helper=1` and `holo.helper.uid=<uid>`, where `<uid>` is the user ID that runs holo. Before `holo backup create` or `holo restore` starts, holo SHALL kill only running helpers whose `holo.helper.uid` is its own user ID, and SHALL leave the other helpers running.

#### Scenario: Helper of another user

- **GIVEN** a running container labelled `holo.helper=1` and `holo.helper.uid` with another user's ID
- **WHEN** the user runs `holo backup create` or `holo restore`
- **THEN** holo leaves it running and runs no `docker kill`

#### Scenario: Helper without an owner

- **GIVEN** a running container labelled `holo.helper=1` without `holo.helper.uid`, left by an older holo
- **WHEN** the user runs `holo backup create`
- **THEN** holo leaves it running, notes that it found a backup helper of unknown owner, and names it
