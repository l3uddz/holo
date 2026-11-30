## MODIFIED Requirements

### Requirement: How holo removes an image

holo SHALL remove each chosen image with `docker image rm --no-prune <image ID>`, without force, so that Docker keeps the image's parent images and refuses an image that a container uses. On success it SHALL log `removed image <short ID>` as a detail under the step, with the first 12 hex characters of the ID and never the image reference. A failed removal SHALL log at `debug` that holo could not confirm it, and SHALL never fail `up`.

#### Scenario: Removed

- **GIVEN** holo chose `sha256:1111…`
- **WHEN** `docker image rm --no-prune sha256:1111…` succeeds
- **THEN** holo logs `    removed image 111111111111` under `→ removing images the stack replaced`

#### Scenario: Docker refuses the removal

- **GIVEN** `docker image rm` fails, for example because another container still uses the image
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs at `debug` that it could not confirm the removal, and `up` succeeds

## ADDED Requirements

### Requirement: Image step result

After the removals, holo SHALL close the image step with `removed <n> replaced image(s)` at `info`, or with the note `no replaced images to remove` when it removed none. When holo keeps the replaced images for a reason, its warning or note SHALL close the step instead.

#### Scenario: One image removed

- **WHEN** holo removes one replaced image
- **THEN** the step closes with `✓ removed 1 replaced image(s)`

#### Scenario: Nothing to remove

- **GIVEN** the stack replaced no image, or Docker refused every removal
- **WHEN** the user runs `holo docker up`
- **THEN** holo logs `· no replaced images to remove` right after `→ removing images the stack replaced`

### Requirement: Bind-mount step lines

When the stack has bind sources inside `data_dir`, holo SHALL log the step `ensuring bind-mount paths under <data_dir> exist`. Under it, holo SHALL list each path it checked, once, as `created <directory>` or `exists  <path>`: the file of a file source that exists, else the directory holo needs. It SHALL close the step with `bind-mount paths ready: <n> created, <m> existed`. Without such sources, holo SHALL log only the note `no bind-mount paths under <data_dir>`.

#### Scenario: Created and existing paths

- **GIVEN** bind sources `/opt/app/config`, which is missing, and `/opt/db`, which exists
- **WHEN** the user runs `holo docker up`
- **THEN** stderr shows `→ ensuring bind-mount paths under /opt exist`, `    created /opt/app/config`, `    exists  /opt/db` and `✓ bind-mount paths ready: 1 created, 1 existed`

#### Scenario: No bind mounts in the data directory

- **GIVEN** the stack has no bind source inside `data_dir`
- **WHEN** the user runs `holo docker up`
- **THEN** stderr shows `· no bind-mount paths under /opt` and no bind-mount step
