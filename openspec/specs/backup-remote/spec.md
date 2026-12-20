# backup-remote Specification

## Purpose

Keeps a copy of each backup run on an rclone remote that the user sets up, such as Google Drive or S3, so the history survives the loss of the host, and lets the user list and download those runs.

## Requirements

### Requirement: Remote folder of a host

holo SHALL keep the runs of a host in `<backup_remote>/<host>/<run>`, where `<host>` is the host name that holo records in `manifest.toml`. holo SHALL add a `/` between `backup_remote` and `<host>` unless `backup_remote` ends with `:` or `/`. When the host name is empty, `.`, `..`, or holds `/`, holo SHALL fail and say to set the `hostname` preference.

#### Scenario: Remote at its root

- **GIVEN** `backup_remote` is `holo_backup:` and the host name is `nuc`
- **WHEN** holo uploads the run `20261201T030000Z`
- **THEN** the run's files land in `holo_backup:nuc/20261201T030000Z`

#### Scenario: Remote with a path

- **GIVEN** `backup_remote` is `holo_backup:servers` and the host name is `nuc`
- **WHEN** holo uploads the run `20261201T030000Z`
- **THEN** the run's files land in `holo_backup:servers/nuc/20261201T030000Z`

### Requirement: Uploaded and healthy runs

A run folder on the remote SHALL count as uploaded only when its `manifest.toml` is there, with the size of the local manifest when the run is in `backup_dir`. A run SHALL count as healthy when its manifest marks every archive complete. holo SHALL read the manifest of an uploaded run that is not in `backup_dir` with `rclone cat`. When it cannot read that manifest, holo SHALL warn, name the run, and count it as not uploaded.

#### Scenario: Folder without a manifest

- **GIVEN** the host folder on the remote holds `20261201T030000Z` with archives but no `manifest.toml`
- **WHEN** holo lists the remote
- **THEN** that run counts as not uploaded

#### Scenario: Manifest cut short

- **GIVEN** a local run whose `manifest.toml` on the remote is shorter than the local one
- **WHEN** `holo backup create` uploads what is missing
- **THEN** holo uploads the run again and replaces the remote `manifest.toml`

#### Scenario: Unreadable remote manifest

- **GIVEN** a remote run that is not in `backup_dir` and whose `manifest.toml` is not a valid manifest
- **WHEN** `holo backup create` lists the remote
- **THEN** holo warns and names the run, still uploads the new run, and never deletes that folder

### Requirement: Remote window

The remote window SHALL be the newest `backup_keep_remote` healthy runs of the host, from the uploaded runs and the local runs whose manifest names this host, and every such run newer than the oldest of them. When there are fewer healthy runs, every run SHALL be in the window. Runs outside the window are expired.

#### Scenario: Failed runs do not push out healthy ones

- **GIVEN** `backup_keep_remote` is `2`, the healthy runs `20261201T030000Z` and `20261202T030000Z`, and the newer runs `20261203T030000Z` and `20261204T030000Z` with a failed app
- **WHEN** holo works out the window
- **THEN** the window holds all four runs, because only two of them are healthy

### Requirement: Remote listing

holo SHALL list the host folder once per command with `rclone lsjson -R`. It SHALL also use this command for run folders during upload. If the host listing exits with 3, holo SHALL run `rclone lsjson --stat <backup_remote>`. The host list SHALL count as empty only if the stat reports a folder or exits with 3. If the host listing fails, holo SHALL warn, skip uploads and deletions, and exit with 1.

#### Scenario: First upload of a host

- **GIVEN** the host folder doesn't exist on the remote
- **WHEN** `holo backup create` writes a run
- **THEN** holo uploads the run and exits with 0

#### Scenario: Remote unreachable

- **GIVEN** `rclone lsjson -R` fails with exit 1
- **WHEN** `holo backup create` writes a run
- **THEN** the run stays in `backup_dir`, holo deletes no run, warns, and exits with 1

#### Scenario: Broken backup remote path

- **GIVEN** the host folder listing exits with 3 and the stat reports a file or fails with exit 6
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns `cannot list backup remote`, uploads nothing, deletes no run, and exits with 1

#### Scenario: Unknown file size

- **GIVEN** rclone reports a negative size for a file
- **WHEN** holo reads the JSON listing
- **THEN** the file does not fail the listing and its size never matches an archive

### Requirement: rclone is needed

Every command that uses the remote SHALL run `rclone` from `PATH`. When `rclone` is missing, holo SHALL fail with an error that says to install rclone or unset `backup_remote`. When `backup_remote` is unset, `holo backup create` SHALL run no `rclone` command, and `holo backup upload`, `download` and `ls --remote` SHALL fail and say to set `backup_remote`.

#### Scenario: rclone missing

- **GIVEN** `backup_remote` is set and no `rclone` is on `PATH`
- **WHEN** the user runs `holo backup upload`
- **THEN** holo fails and says to install rclone or unset `backup_remote`

#### Scenario: No remote set

- **WHEN** the user runs `holo backup create` without `backup_remote`
- **THEN** holo writes the run, applies local retention, and runs no `rclone` command

### Requirement: rclone settings that skip files

holo SHALL remove from rclone's environment every `RCLONE_*` variable that selects, redirects, logs, or skips files — including `RCLONE_MAX_SIZE`, `RCLONE_EXCLUDE`, `RCLONE_HASH_FILTER`, `RCLONE_COMPARE_DEST`, `RCLONE_LOG_FILE`, `RCLONE_SYSLOG`, `RCLONE_IGNORE_ERRORS`, `RCLONE_BACKUP_DIR`, `RCLONE_SUFFIX*`, `RCLONE_IMMUTABLE`, `RCLONE_MAX_DELETE*`, and `RCLONE_NO_CHECK_DEST` — and keep every other variable, such as backend settings.

#### Scenario: Size filter set

- **GIVEN** `RCLONE_MAX_SIZE=50M` and a run with a 100 MiB archive
- **WHEN** holo uploads the run
- **THEN** the archive reaches the remote and the run counts as uploaded

#### Scenario: Disruptive rclone logging or backup-dir variables set

- **GIVEN** `RCLONE_LOG_FILE=/tmp/rclone.log`, `RCLONE_IGNORE_ERRORS=true`, or `RCLONE_BACKUP_DIR=remote:trash` is set in the environment
- **WHEN** holo invokes rclone
- **THEN** holo strips those variables from rclone's environment while keeping backend configuration variables

### Requirement: Google Drive upload limit

holo SHALL run rclone with `RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT=true` unless that variable is set in holo's environment, in which case holo SHALL keep the user's value. Only Google Drive remotes, also inside a `crypt` remote, read it. Other backends, such as S3, SFTP, SMB or a local folder, ignore it.

#### Scenario: Daily limit reached

- **GIVEN** a Google Drive remote that has reached its daily upload limit
- **WHEN** holo uploads a run
- **THEN** rclone stops at once, holo warns that the upload failed with rclone's error, keeps the run local, and exits with 1

#### Scenario: User's own setting

- **GIVEN** `RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT=false` in holo's environment
- **WHEN** holo runs rclone
- **THEN** rclone gets `false`

### Requirement: Google Drive chunk size

holo SHALL run the `rclone copy` of an upload with `RCLONE_DRIVE_CHUNK_SIZE=128M`, unless that variable is set in holo's environment or a remote of type `drive` in the output of `rclone config redacted` sets `chunk_size`. In those cases, and when rclone cannot print its configuration, holo SHALL leave the variable as it is. Only Google Drive remotes, also inside a `crypt` remote, read it.

#### Scenario: No chunk size set

- **GIVEN** a Google Drive remote without `chunk_size` in `rclone.conf`
- **WHEN** holo uploads a run
- **THEN** rclone gets `RCLONE_DRIVE_CHUNK_SIZE=128M`

#### Scenario: Chunk size in rclone.conf

- **GIVEN** a Google Drive remote with `chunk_size = 32M` in `rclone.conf`
- **WHEN** holo uploads a run
- **THEN** holo does not set `RCLONE_DRIVE_CHUNK_SIZE`, so rclone uses 32 MiB

#### Scenario: Chunk size in the environment

- **GIVEN** `RCLONE_DRIVE_CHUNK_SIZE=64M` in holo's environment
- **WHEN** holo uploads a run
- **THEN** rclone gets `64M`

### Requirement: Checks before an upload

Before it uploads a run, holo SHALL check that every archive the manifest marks complete is in the run folder with the size the manifest records, and SHALL not upload into a remote run folder that holds a file the local run lacks. In both cases holo SHALL warn, name the file, and leave the run not uploaded.

#### Scenario: Archive missing locally

- **GIVEN** `apps/plex.tar.zst` was deleted from a run by hand
- **WHEN** holo uploads the run
- **THEN** holo warns, names the archive, and uploads nothing of that run

#### Scenario: Foreign file in the remote folder

- **GIVEN** the remote folder of the run holds `notes.txt`
- **WHEN** holo uploads the run
- **THEN** holo warns, names `notes.txt`, and copies no `manifest.toml`

### Requirement: Archive check during an upload

While rclone copies a run whose folder is not in the remote listing, holo SHALL check every archive the manifest marks complete against the SHA-256 the manifest records. When one fails, holo SHALL warn, name it, stop rclone, copy no `manifest.toml`, and then remove the remote run folder as "Removal of a stopped upload" says. The check SHALL finish also when the copy fails.

#### Scenario: Archive changed after the backup

- **GIVEN** `backup_keep_remote` is 1, an older run is uploaded, and one byte of an archive of a newer local run changed after the backup, at the same size
- **WHEN** the user runs `holo backup upload`
- **THEN** holo stops the copy, warns that the archive failed its check, leaves nothing of the newer run on the remote, exits 1, and keeps the older run on the remote

### Requirement: Archive check before a resumed upload

When the remote already has a folder for the run, holo SHALL finish the same archive check before it copies a file, because the archives there can be the last good ones. When an archive fails, holo SHALL warn, name it, and change nothing in the remote folder. The detail line then says `checking <run> before the upload`.

#### Scenario: Archive of a resumed upload changed

- **GIVEN** the remote folder of the run holds some archives of an earlier upload that stopped, and a local archive changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, runs no `rclone copy`, and leaves the archives on the remote as they are

### Requirement: Removal of a stopped upload

After holo stops an upload, it SHALL list the remote run folder and remove it with `rclone purge`. If the folder holds a `manifest.toml` or a file that the local run lacks, the upload did not create it alone, and holo SHALL keep it and warn.

#### Scenario: The remote listing missed the run

- **GIVEN** the run folder on the remote is a symlink to a folder with a `manifest.toml`, which the listing of the host leaves out, and a local archive of that run changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that it cannot remove the incomplete run, and keeps the folder

### Requirement: Local retention after a failed archive check

After a failed archive check, only local runs confirmed on the remote SHALL count toward `backup_keep_local` in that pass; a foreign file counts like a failed copy.

#### Scenario: The last good local run stays

- **GIVEN** `backup_keep_local` and `backup_keep_remote` are 1, an older healthy local run, an empty remote, and a newer local run whose archive changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, exits 1, and keeps both local runs

#### Scenario: The copy fails before the check ends

- **GIVEN** `backup_keep_local` and `backup_keep_remote` are 1, an older healthy local run, and a newer local run whose archive changed after the backup
- **WHEN** the user runs `holo backup upload` and `rclone copy` fails at once
- **THEN** holo still warns that the archive failed its check, and keeps both local runs

#### Scenario: A newer unchecked run is damaged too

- **GIVEN** `backup_keep_local` and `backup_keep_remote` are 1, an empty remote, an older healthy local run, and two newer local runs whose archives changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo checks only the newest run, warns that its archive failed its check, exits 1, and keeps all three local runs

### Requirement: Upload a run

holo SHALL upload a run with `rclone copy <run folder> <remote run folder> --exclude /manifest.toml`. It SHALL then list the remote run folder and check that every file of the local run except `manifest.toml` is there with the same size, and compare the contents as "MD5 check of an upload" and "Content check of an upload" say. Only when both pass SHALL it run `rclone copyto <run folder>/manifest.toml <remote run folder>/manifest.toml`.

#### Scenario: Run uploaded

- **GIVEN** `backup_remote` is set
- **WHEN** `holo backup create` writes the run `20261201T030000Z`
- **THEN** holo copies the archives, checks them, copies `manifest.toml` last, and logs `✓ uploaded 20261201T030000Z`

#### Scenario: Check fails

- **GIVEN** an archive on the remote has another size than the local one
- **WHEN** holo uploads the run
- **THEN** holo does not copy `manifest.toml`, warns and names the archive, and the run stays not uploaded

#### Scenario: Interrupted upload

- **WHEN** a signal stops holo during the upload of a run, before the copy of `manifest.toml` has finished on the remote
- **THEN** holo stops rclone, the run stays not uploaded, holo deletes no run, and exits with 130

### Requirement: Manifest check after the upload

After the copy of `manifest.toml`, holo SHALL list the remote run folder again. When `manifest.toml` is missing there or its size differs from the local one, the upload SHALL fail, and holo SHALL warn and name the run.

#### Scenario: Manifest copy cut short

- **GIVEN** the remote keeps only part of `manifest.toml`
- **WHEN** holo uploads the run
- **THEN** holo warns that the remote `manifest.toml` has the wrong size, and the run counts as not uploaded

### Requirement: Upload output

holo SHALL log `→ uploading <run>` before an upload, the details `checking <run> during the upload` and, after the copy, `checking <run> on the remote`, and `✓ uploaded <run>` after verification. holo SHALL use `--use-json-log` for every rclone command. By default, holo SHALL omit messages from successful commands and expected exit-3 listings. With `-v` it SHALL show each message as a live detail line. A line that cannot be read as a JSON log SHALL count as plain text.

#### Scenario: Upload lines

- **WHEN** holo uploads the run `20261201T030000Z`
- **THEN** stderr shows `→ uploading 20261201T030000Z`, then `checking 20261201T030000Z during the upload`, then `checking 20261201T030000Z on the remote`, then `✓ uploaded 20261201T030000Z`

### Requirement: rclone failure message

When an rclone command fails, holo SHALL report the first error message, which names the cause, after its file (`<file>: <message>`) when rclone names one. An error on another file SHALL count as another error. When rclone logs other errors and holo has yet to show them, holo SHALL point to `-v`. Without an error message, holo SHALL report the last message of any level.

#### Scenario: A failed rclone command

- **GIVEN** rclone logs a failed folder creation, then a failed `chtimes` on that folder, then a notice
- **WHEN** the copy fails
- **THEN** the warning includes the folder creation error and says to run with `-v` to see every rclone message

#### Scenario: A failed upload at the debug log level

- **GIVEN** holo runs with `-v` and rclone logs a failed folder creation, then a failed `chtimes`
- **WHEN** the copy fails
- **THEN** holo shows both rclone messages as detail lines and warns about the folder creation error without a `-v` hint

#### Scenario: Two archives differ

- **GIVEN** rclone logs `md5 differ` for `apps/alpha.tar.zst`, then for `holo.tar.zst`
- **WHEN** `rclone check` fails
- **THEN** the warning includes `apps/alpha.tar.zst: md5 differ` and says to run with `-v` to see every rclone message

### Requirement: Upload what is missing

After `holo backup create` writes a run, and when the user runs `holo backup upload`, holo SHALL upload, oldest first, each local run in the remote window whose manifest names this host and that is not uploaded. It SHALL not upload expired runs, `.partial` folders, or runs of another host. When an upload fails, holo SHALL warn with the run and the error, go on with the next run, and exit with 1 at the end. With `backup_keep_local` `0`, upload refreshes the estimate cache before local retention.

#### Scenario: Catch up after a failed upload

- **GIVEN** the upload of `20261201T030000Z` failed, and the remote works again
- **WHEN** `holo backup create` writes `20261202T030000Z`
- **THEN** holo uploads `20261201T030000Z`, then `20261202T030000Z`

#### Scenario: Upload by hand

- **GIVEN** two local runs in the window that are not uploaded
- **WHEN** the user runs `holo backup upload`
- **THEN** holo uploads both, makes no new run, applies remote expiry and local retention, and exits with 0

#### Scenario: Upload by hand with zero local retention

- **GIVEN** `backup_keep_local` is `0`, and `20261201T030000Z` remained in `backup_dir` after an earlier failed upload
- **WHEN** the user runs `holo backup upload` and the upload plus post-upload verification succeed
- **THEN** holo uploads and verifies `20261201T030000Z`, updates the cached last healthy run metadata, removes the local folder `20261201T030000Z` from `backup_dir`, and exits with 0

#### Scenario: Nothing to upload

- **WHEN** the user runs `holo backup upload` and every local run in the window is uploaded
- **THEN** holo notes `· every run is on the remote` and exits with 0

#### Scenario: No local run of this host

- **GIVEN** every finished local run belongs to another host
- **WHEN** the user runs `holo backup upload`
- **THEN** holo notes ``· no finished local run of host `<hostname>` to upload`` and exits with 0

#### Scenario: Downloaded run of another host

- **GIVEN** `backup_dir` holds a run that `holo backup download --host old` fetched
- **WHEN** `holo backup create` uploads what is missing
- **THEN** holo does not upload that run

### Requirement: Remote expiry

After the uploads, holo SHALL work out the window again from the runs that are uploaded now, and SHALL delete each uploaded run of its host outside it: first `rclone moveto` renames `manifest.toml` to `holo-expiring`, then `rclone delete --exclude /holo-expiring` and `rclone purge` delete the folder, marker last. It SHALL log `· removed run <name> from the remote` for each. holo SHALL never delete a folder with neither file, a folder outside its host's folder, or a name that is not a run time.

#### Scenario: Old remote runs removed

- **GIVEN** `backup_keep_remote` is `14` and 15 healthy uploaded runs
- **WHEN** `holo backup create` uploads a 16th healthy run
- **THEN** holo deletes the two oldest runs of its host, each first marked with `holo-expiring`, and no folder of another host

#### Scenario: Newer upload failed

- **GIVEN** `backup_keep_remote` is `1`, one healthy uploaded run, and a newer healthy local run whose upload fails
- **WHEN** remote expiry runs
- **THEN** holo keeps the uploaded run

#### Scenario: Leftover upload

- **GIVEN** an old folder without `manifest.toml` in the host folder
- **WHEN** remote expiry runs
- **THEN** holo leaves the folder in place

### Requirement: List remote runs

`holo backup ls --remote [--host <host>]` SHALL print one line per run folder of the host on the remote to stdout, newest first, with the run name, its age, `uploaded` or `incomplete`, and the size of its files in the units of `holo backup ls`. After the runs, it SHALL print the total line as `holo backup ls` does. `--host` SHALL choose the folder of another host.

#### Scenario: Remote runs listed

- **GIVEN** two uploaded runs on the remote and one folder without `manifest.toml`
- **WHEN** the user runs `holo backup ls --remote`
- **THEN** stdout lists the three runs with their sizes, marks the one without `manifest.toml` `incomplete`, and ends with `total  3 runs  <size>`

### Requirement: Download a run

`holo backup download <run|latest> [--host <host>]` SHALL copy an uploaded run into `backup_dir`. `latest` SHALL mean the newest uploaded run whose manifest holo can read, with a warning for each newer run it skips. `--host` SHALL read the folder of another host, such as the old host before a restore on a new one. holo SHALL refuse a run that exists in `backup_dir`, a run that is not uploaded, and a run whose manifest it cannot read, before it creates any folder.

#### Scenario: Restore an older run

- **GIVEN** the run `20261120T030000Z` is only on the remote
- **WHEN** the user runs `holo backup download 20261120T030000Z`
- **THEN** holo copies it into `backup_dir`, checks it, logs `✓ downloaded 20261120T030000Z`, and `holo restore 20261120T030000Z` can use it

#### Scenario: Newest manifest cut short

- **GIVEN** the newest uploaded run has a `manifest.toml` cut short, and an older uploaded run is readable
- **WHEN** the user runs `holo backup download latest`
- **THEN** holo warns that it cannot read the newest run, downloads the older one, and logs `✓ downloaded <older run>`

### Requirement: Private and checked downloads

holo SHALL download into a new folder `<run>.partial` with mode 0700 and set each file to mode 0600. If `<run>.partial` exists, holo SHALL fail, name it, and say to remove it. holo SHALL check the SHA-256, manifest host ownership, and contents of each complete archive, report its path inside the run, and stop verification promptly on interruption. holo SHALL rename the folder to `<run>` only after all checks pass.

#### Scenario: Damaged download

- **WHEN** a downloaded archive does not match its SHA-256 in the manifest
- **THEN** holo fails, reports the archive by its path inside the run, and leaves the folder as `<run>.partial`

#### Scenario: Run with a failed app

- **GIVEN** an uploaded run whose manifest marks the app `plex` as failed
- **WHEN** the user downloads it
- **THEN** holo checks the other archives and publishes the run

#### Scenario: Interrupted during post-download verification

- **GIVEN** `holo backup download` has downloaded archives and is verifying them before rename
- **WHEN** the user presses Ctrl-C
- **THEN** holo stops verifying promptly, leaves `<run>.partial` unpublished, and exits with 130

### Requirement: Remote commands take the backup lock

`holo backup upload` and `holo backup download` SHALL take the backup lock as `holo backup create` does, and fail at once when another command holds it. `holo backup ls --remote` and `holo backup ls --all` SHALL not take it.

#### Scenario: Upload during a backup

- **GIVEN** `holo backup create` is running
- **WHEN** the user runs `holo backup upload`
- **THEN** holo fails and reports that the backup lock is held

### Requirement: Interrupted remote commands

On a caught SIGINT, SIGTERM or SIGHUP (preserving signals already ignored by the parent), holo SHALL send the signal to rclone's process group, wait for it, stop the archive check of an upload between archives and between reads, start no later upload or deletion, and exit with 130, in `holo backup create`, `upload` and `download`. A second signal SHALL send SIGKILL to rclone's process group and exit at once.

#### Scenario: Signal during a download

- **WHEN** the user presses Ctrl-C during `holo backup download`
- **THEN** rclone stops, the folder stays `<run>.partial`, and holo exits with 130

#### Scenario: Second signal during a stuck remote transfer

- **GIVEN** `holo backup upload` received a first SIGINT and rclone has not exited yet
- **WHEN** a second SIGINT arrives
- **THEN** holo sends SIGKILL to rclone's process group and exits at once with 130

#### Scenario: Inherited SIGHUP ignore during remote upload

- **GIVEN** `holo backup upload` is started with `SIGHUP` ignored (such as under `nohup`)
- **WHEN** `SIGHUP` arrives during the upload
- **THEN** holo ignores `SIGHUP` and finishes the upload normally

#### Scenario: Signal after a written backup

- **GIVEN** `holo backup create` wrote its run and `backup_remote` is set
- **WHEN** a signal stops the upload or retention
- **THEN** holo warns `! upload interrupted; run holo backup upload to finish it` and exits with 130

#### Scenario: Signal during the archive check of an upload

- **WHEN** the user presses Ctrl-C while holo checks the archives of a run and rclone copies them
- **THEN** rclone gets only that signal, holo stops reading the archives, copies no `manifest.toml`, removes nothing from the remote, keeps every local run, and exits with 130

### Requirement: rclone credentials

holo SHALL pass rclone only run folders and remote paths. The only `rclone config` command it runs SHALL be `rclone config redacted`, which hides secrets. holo SHALL never print or log rclone's configuration, and SHALL leave credentials there.

#### Scenario: Credentials stay in rclone

- **WHEN** holo uploads a run
- **THEN** no rclone command line that holo runs or logs holds a token or password

### Requirement: Transfer progress

During the `rclone copy` of an upload and of a download, holo SHALL pass `--stats 1s --stats-log-level NOTICE` and show the progress line of the `backup` capability from the `bytes` and `totalBytes` of rclone's stats. Stats SHALL never appear as rclone messages, also not with `-v`, and SHALL never be named in an error. Other rclone commands SHALL run without these flags.

#### Scenario: Long upload

- **GIVEN** a run of 400 GiB and a slow remote
- **WHEN** holo uploads the run on a terminal
- **THEN** a progress line under `→ uploading <run>` shows the bytes sent, the run's total, the speed and the time left, and disappears before `✓ uploaded <run>`

### Requirement: List local and remote runs together

`holo backup ls --all` SHALL print one line per run on stdout, newest first, for the runs that `holo backup ls` lists and the run folders of this host on the remote. A local `<run>.partial` folder and a remote folder `<run>` SHALL share one line. A line with a local copy SHALL give the place after the name, then the fields of `holo backup ls`. A remote-only line SHALL give `remote`, `uploaded` or `incomplete`, `-`, its size, and `-`. The total line SHALL follow as in `holo backup ls`.

#### Scenario: Runs in both places

- **GIVEN** run `20261203T030000Z` only in `backup_dir`, run `20261202T030000Z` in `backup_dir` and uploaded, and run `20261201T030000Z` only uploaded
- **WHEN** the user runs `holo backup ls --all`
- **THEN** stdout lists the three runs once each, marked `local`, `local+remote` and `remote`, and ends with `total  3 runs  <size>`

### Requirement: Place of a run in the combined list

The place SHALL be `local` when the remote has no folder for the run, `local+remote` when the remote copy is uploaded, and `local+remote(incomplete)` when the remote folder has no `manifest.toml`.

#### Scenario: Upload not finished

- **GIVEN** a complete local run whose remote folder has no `manifest.toml`
- **WHEN** the user runs `holo backup ls --all`
- **THEN** its line shows `local+remote(incomplete)` and `complete`

### Requirement: Combined list limits

holo SHALL warn about an unreadable local run and leave its local copy out of `holo backup ls --all`. If the remote cannot be listed, holo SHALL warn, print nothing on stdout and exit with 1. `--all` SHALL not be used with `--remote` or `--host`.

#### Scenario: Remote cannot be listed

- **GIVEN** rclone fails to list the backup remote
- **WHEN** the user runs `holo backup ls --all`
- **THEN** holo warns that it cannot list the backup remote, prints nothing on stdout, and exits with 1

### Requirement: Finish an interrupted expiry

After it lists the remote and before its uploads, each upload or backup SHALL remove, in the same steps, every run folder of its host that has `holo-expiring` and no `manifest.toml`, and log `· finished removing run <name> from the remote`. A removal that fails SHALL warn, name the run, and make the command exit with 1 after the other steps.

#### Scenario: Purge failed in an earlier run

- **GIVEN** the removal of an expired run failed half way, so its folder holds `holo-expiring` and some archives but no `manifest.toml`
- **WHEN** the user runs `holo backup upload`
- **THEN** holo removes the folder and logs `· finished removing run <name> from the remote`
- **AND** a folder without `manifest.toml` and without `holo-expiring` stays in place

### Requirement: MD5 check of an upload

At its first upload, a command SHALL run `rclone backend features <remote run folder>`. When it lists `md5`, holo SHALL compute the MD5 of each archive from the same bytes as its SHA-256, and compare it with the one that `rclone lsjson -R --hash --hash-type md5` lists. A different MD5 SHALL fail the upload and name the file. When every file except `manifest.toml` has the same MD5 on both sides, holo SHALL run no other content check.

#### Scenario: Remote with MD5

- **GIVEN** `backup_remote` lists `md5` and has one for every file, such as Google Drive
- **WHEN** holo uploads a run
- **THEN** holo compares the MD5 of every archive and runs neither `rclone check` nor `rclone cryptcheck`

#### Scenario: Other bytes on a remote with MD5

- **GIVEN** `backup_remote` lists `md5`, and `holo.tar.zst` on the remote has the right size but other bytes
- **WHEN** holo uploads the run
- **THEN** holo warns `remote file holo.tar.zst: md5 differ`, copies no `manifest.toml`, and exits 1

### Requirement: Content check of an upload

Without an MD5 for every file, holo SHALL run `rclone <check> --one-way <run folder> <remote run folder> --exclude /manifest.toml`. When the features list a hash, `<check>` is `check`. Otherwise it is `cryptcheck` when `rclone cryptcheck --one-way <empty folder> <remote run folder>` succeeds, and else `check`. In that last case, and when a passing check logs that it could not check some hashes, holo SHALL warn once per command that the check compares only sizes.

#### Scenario: Crypt remote

- **GIVEN** `backup_remote` is an rclone `crypt` remote over a remote with hashes, and an archive on the remote has the right size but other bytes
- **WHEN** holo uploads the run
- **THEN** `rclone cryptcheck` fails and names the archive, holo copies no `manifest.toml`, and exits 1

#### Scenario: Remote without a hash

- **GIVEN** `backup_remote` has no hash and is not a crypt remote over one
- **WHEN** the user runs `holo backup upload` for two runs
- **THEN** holo warns once that the upload check compares only file sizes, and uploads both runs

#### Scenario: Remote that lists a hash but has none for a file

- **GIVEN** `backup_remote` lists `md5` but has none for some files, and `rclone check` passes but logs `2 hashes could not be checked`
- **WHEN** the user runs `holo backup upload` for two runs
- **THEN** holo warns once that the upload check compares only the sizes of those files, and uploads both runs

### Requirement: Distinct local finished and partial runs in combined listing

When `backup_dir` contains both a finished run `<run>` and an incomplete folder `<run>.partial` with the same timestamp, `holo backup ls --all` SHALL preserve both entries as distinct rows instead of letting one overwrite the other.

#### Scenario: Same-timestamp local finished and partial runs stay distinct

- **GIVEN** `backup_dir` contains both `20261202T030000Z` and `20261202T030000Z.partial`
- **WHEN** the user runs `holo backup ls --all`
- **THEN** stdout lists both runs without overwriting one entry with the other

### Requirement: Failed upload checks with zero local retention

When `backup_keep_local` is `0` and any run fails its archive check in this pass, local retention SHALL delete only local runs confirmed on the remote, keeping every un-uploaded local run (including older healthy local runs outside the pending remote window).

#### Scenario: The last good local run stays with zero local retention

- **GIVEN** `backup_keep_local` is `0`, `backup_keep_remote` is `1`, an older healthy local run, an empty remote, and a newer local run whose archive changed after the backup
- **WHEN** the user runs `holo backup upload`
- **THEN** holo warns that the archive failed its check, exits 1, and keeps both local runs
