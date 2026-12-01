# Backup and restore

## Back up and restore a host

Run these commands with the [static release binary](../README.md#install) and a local
Docker daemon. The helper container runs the same binary as root to read and
write app files that belong to other users.

```sh
holo backup create --dry-run
holo backup create
holo backup create media/plex --exclude '/cache/'
holo backup ls
holo backup verify latest
holo restore latest media/plex --dry-run
holo restore latest media/plex
```

The example address assumes that you registered a stack named `media` with
a service named `plex`. You can use the service name alone when it identifies
the app. Use a real directory at `<data_dir>/<name>` for each app. Backup
includes disabled services when they have a data folder. It reports named volumes and bind
sources under `data_dir` that lie outside the app folders.

### Backup runs

Each run contains a full copy of the selected apps, the configuration, and
the stacks. The default destination is `$HOME/holo-backups`.
Set `backup_dir` to use another directory. Keep it outside `data_dir`, the
registered stacks and the configuration directory.

```text
<backup_dir>/<YYYYMMDDTHHMMSSZ>/
  manifest.toml
  holo.tar.zst
  apps/
    plex.tar.zst
```

The run name uses UTC. The manifest lists the files, modes, hashes and
failures. `holo.tar.zst` contains the configuration, any stored variables
from `env.toml`, and every registered stack. It includes local Compose
overrides and leaves out the generated `compose.auto*.yml` files. holo
reports unreadable stack files in the manifest.

Run directories use mode 0700 and their files use mode 0600. Keep copies
private because they contain secrets. Use `holo backup ls` to see which runs are available. Remove unwanted run directories yourself to free space.
holo keeps interrupted runs with a `.partial` suffix. `latest` selects the
newest finished run, which can contain failed apps.

### Backup modes

A snapshot records a filesystem at one moment. A btrfs snapshot captures
the state after a power cut. A database can use its journal to recover when
it starts from that state.

To use snapshots, install `btrfs-progs` on the host. If `/srv/storage`
is a btrfs mount and `/srv/storage/apps` is a new path, create the
subvolume and give your user ownership.

```sh
sudo btrfs subvolume create /srv/storage/apps
sudo chown "$(id -u):$(id -g)" /srv/storage/apps
```

If you already have app data, move it into the subvolume while those apps
are stopped. Set the path in holo.

```sh
holo config set data_dir /srv/storage/apps
```

Edit the existing entry for the btrfs filesystem in `/etc/fstab`. Add
`user_subvol_rm_allowed` to its options and keep your other mount options.
This example uses a filesystem labeled `example-data`.

```fstab
LABEL=example-data /srv/storage btrfs defaults,user_subvol_rm_allowed 0 0
```

Reboot to apply the mount options. Run `holo backup create --dry-run` to
see whether holo can use a snapshot. The dry run can regenerate the
Compose files that holo uses to read backup labels.
See the [btrfs mount options](https://btrfs.readthedocs.io/en/latest/ch-mount-options.html).

When the host supports snapshots, holo makes one read-only snapshot and
uses it for the apps that it contains. Apps on separate mounts or
subvolumes use the stop-per-app mode. A deeper subvolume inside a snapshot
app fails that app. If holo cannot use a snapshot, it reports the reason
and stops containers per app. Before backup and restore, holo removes
stale snapshots in `data_dir` and stops if cleanup fails. A dry run
reports stale snapshots and leaves them in place.

In stop-per-app mode, holo stops the containers that have a writable bind
mount into the app folder. A bind mount exposes a host path in a container.
It stops containers that share a provider's network namespace first, then
starts those containers after the provider. The namespace is the
provider's network environment. A container that mounts all of `data_dir`
stays running. Use `--live` to read the app folders while the containers run.
A live backup can contain files from different moments.

### Backup rules

Put `backup.toml` next to an app's `compose.yml` to set its rules.

```toml
skip = false
exclude = ["/cache/", "*.tmp", "logs/**/debug.log"]
```

You can also set these labels on a Compose service that binds one app folder.

```yaml
labels:
  holo.backup.skip: "false"
  holo.backup.exclude: |
    /cache/
    *.tmp
  holo.backup.stop: "false"
```

The file and the labels can set `skip` to true. An explicit app address
overrides that choice. Use `holo.backup.stop: "false"` to keep a container
running during a backup. Restore stops containers that bind the app data
even when they have that label. Disabled services use their
`backup.toml` instead of Compose labels.

Use `--exclude` more than once to add patterns for a run. Patterns use
`.gitignore` syntax relative to the app folder. A name without a slash
matches at any depth. A leading slash starts at the app folder. A trailing
slash matches a folder. Use `**` to match across folders. Use `!` to keep a
path that an earlier pattern excludes. An excluded folder stays in the
archive as an empty folder, so `!` cannot keep a file inside it.

### Restore on a new host

Copy a finished run to the new host and install holo and Docker. Use the run
folder path if it is outside the new host's `backup_dir`.

```sh
holo restore /srv/backups/20261130T010000Z --dry-run
holo restore /srv/backups/20261130T010000Z
holo config
```

With no app addresses, restore writes the configuration and stacks first,
then restores the app data. Use `--config` for the configuration and stacks
alone or `--apps` for app data alone. A whole run or `--apps` skips failed
app archives, warns about each one, and exits with status 1 after restoring
the rest. If you name a failed app, the restore stops during its checks.
When the original stack was under
the default `stacks_dir`, holo can map it to the new home directory.
A full restore uses `data_dir` from the restored configuration. Set
`HOLO_DATA_DIR` for the command if you need a different path on the new host.
Set the target `uid` and `gid` before restoring if the containers use
different IDs from your user. Restore maps the recorded IDs to the target
IDs and keeps root and other owners. It skips the `security.selinux`
extended attribute so the destination host can apply its own SELinux labels.

If a configuration file or stack folder differs, restore stops during its
checks. Use `--overwrite-config` to keep the existing copy under a
`.replaced-<time>` name and install the archived copy. An app restore keeps
the previous app folder as `.<name>.replaced-<time>`. Use `--discard-old`
to delete it after the containers restart.

Review the restored host preferences before you deploy. When the host
preferences match the new host, run `holo docker up` to deploy the stacks.
