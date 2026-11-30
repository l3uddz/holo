## ADDED Requirements

### Requirement: Folders without a service

holo SHALL print one note per run that lists, in byte order, the visible folders in `data_dir` that have no associated service, as not backed up. It SHALL leave `/opt/containerd`, the folder that containerd keeps by default, out of that note.

#### Scenario: Folders listed once

- **GIVEN** `data_dir` is `/opt` and holds the folders `containerd`, `old` and `spare`, and no service uses them
- **WHEN** the user runs `holo backup create`
- **THEN** holo prints one note that lists `old` and `spare` as not backed up, and doesn't name `containerd`

#### Scenario: Folder named containerd elsewhere

- **GIVEN** `data_dir` is `/srv/apps` and holds the folder `containerd`, which no service uses
- **WHEN** the user runs `holo backup create`
- **THEN** the note lists `containerd`

### Requirement: Snapshot removal output

holo SHALL show the output of the `btrfs` commands that remove a snapshot, except the line `WARNING: cannot read default subvolume id: Operation not permitted`. btrfs prints that line on every delete by a user, and holo SHALL show it only in debug output.

#### Scenario: Known btrfs warning

- **GIVEN** `btrfs subvolume delete` prints `WARNING: cannot read default subvolume id: Operation not permitted` and one other line
- **WHEN** holo removes its snapshot without `--verbose`
- **THEN** only the other line appears

### Requirement: Container names in output

Every line in which holo stops, starts, recovers or would stop a container SHALL name the container by its name, not its ID. The stop journal `backup-stopped` SHALL hold each container's ID and name. holo SHALL start containers by ID. When a journal holds no name for an ID, holo SHALL name that container by the first 12 characters of its ID.

#### Scenario: Stop by name

- **GIVEN** no usable snapshot and the running container `plex` binds `/opt/plex/config`
- **WHEN** the user runs `holo backup create plex`
- **THEN** holo's stop and start lines name `plex`, not its ID

#### Scenario: Recovery by name

- **GIVEN** holo was killed after it stopped `plex`
- **WHEN** the user next runs `holo backup create`
- **THEN** holo starts `plex` by its ID and names `plex` in its output

#### Scenario: Journal without names

- **GIVEN** a `backup-stopped` journal that lists only container IDs
- **WHEN** the user next runs `holo backup create`
- **THEN** holo starts those containers and names each one by the first 12 characters of its ID

### Requirement: Containers kept running

For each container that a backup leaves running only because of `holo.backup.stop: "false"`, holo SHALL print a line that names the container and the label, in the backup and in its dry run.

#### Scenario: Label keeps a container running

- **GIVEN** the container `tunnel` binds `/opt/plex/certs` and has the label `holo.backup.stop: "false"`
- **WHEN** the user runs `holo backup create plex --dry-run`, or the backup without a snapshot
- **THEN** holo prints that it keeps `tunnel` running because of `holo.backup.stop`

### Requirement: Free space in the dry run

The dry run SHALL give the free space of `backup_dir` in binary units with one decimal, such as `38.2 GiB`, and say when the run would create that folder.

#### Scenario: New backup folder

- **GIVEN** `backup_dir` doesn't exist yet
- **WHEN** the user runs `holo backup create --dry-run`
- **THEN** holo prints the free space in binary units and says that the run will create `backup_dir`

## MODIFIED Requirements

### Requirement: App data

An app is one service with data in `<data_dir>/<name>`. holo SHALL archive paths relative to that folder and include disabled services. It SHALL note missing data folders and fail any app whose data folder is a symlink. Once per run it SHALL warn for each named volume and each bind source under `data_dir` outside all app folders.

#### Scenario: Service without data

- **GIVEN** the service `autoheal` and no folder `/opt/autoheal`
- **WHEN** the user runs `holo backup create`
- **THEN** holo notes that `autoheal` has no data folder, and writes no archive for it

#### Scenario: Named volume

- **GIVEN** a service whose Compose file mounts the named volume `cache`
- **WHEN** the user runs `holo backup create`
- **THEN** holo warns that the volume `cache` is not backed up, and finishes the run
