# Upgrade notes

This page helps you move an older host or service to the current version of
holo. Each note explains what changed and what you must do. The other pages
describe only the current behavior. For other terms, see
[Words holo uses](README.md#words-holo-uses).

## Automatic verification for scheduled backups

Scheduled backups now run `restic check --retry-lock 30s` automatically after
a clean run and maintenance whenever a repository is due. The defaults are
`backup_verify_days = 7` (calendar days in `timezone`, or UTC when unset) and
`backup_verify_data = rotate/20` (roughly 5% of packs per check in rotating
slices).

- **First scheduled run after upgrading:** each active repository has no prior
  verification record, so the next scheduled run checks slice `1/20` after
  backup and maintenance finish.
- **Schedules installed before holo 0.17.0:** schedules created by holo 0.17.0
  or newer already pass `--scheduled` and activate automatic verification
  without changes. If your `holo-backup.service` runs plain
  `holo backup create` without `--scheduled`, automatic verification stays off
  until you run `holo backup schedule daily` or `holo backup schedule weekly`
  again (`holo backup schedule show` notes the exact command on stderr).
- **Local-only hosts with a bad `timezone`:** while `backup_verify_days` is at
  least `1`, scheduled runs validate `timezone` before writing snapshots. Fix
  `timezone` with `holo config set timezone <zone>`, unset it for UTC, or set
  `backup_verify_days` to `0`.
- **Tuning or turning it off:** on an egress-metered remote, switch to
  structure-only checks (`holo config set backup_verify_data off`), set an
  approximate byte target (`holo config set backup_verify_data 500M`), or
  disable scheduled checks (`holo config set backup_verify_days 0`). If you
  downgrade to an older holo that does not recognize these keys, unset them
  first with `holo config unset backup_verify_days` and
  `holo config unset backup_verify_data`.

## Backups now use Restic

holo replaced its tar+zstd backup and restore engine with encrypted,
deduplicated Restic repositories (`restic` 0.18.0 or newer). Existing tar run
folders in `backup_dir` and on `backup_remote` are not imported or deleted
automatically; `holo backup` ignores them and creates fresh Restic
repositories at `<backup_dir>/repo` and `<backup_remote>/<host>/repo`.

What changed:

- `holo backup create`, `ls`, `show`, `verify`, `prune`, `rm`, `upload`, and
  `holo restore` require a static `restic` 0.18.0 or newer binary on `PATH`
  and `RESTIC_PASSWORD` in `holo env` (or the environment).
- `holo backup download` is removed. Restore remote runs directly with
  `holo restore <run> [app...] --remote [--host <host>]`.
- `holo backup verify` now checks the whole repository (`restic check`, with
  optional `--remote`, `--host`, `--read-data`, or `--read-data-subset`) and
  no longer takes a run name.
- `holo backup prune` is new for reclaiming unreferenced repository data.
- `backup_keep_local = 0` now streams directly to `<backup_remote>/<host>/repo`
  over a private Unix-socket `rclone` bridge instead of staging a local copy.
- Remote retention now supports GFS windows (`backup_keep_daily`,
  `backup_keep_weekly`, and `backup_keep_monthly`) alongside
  `backup_keep_remote` (`0` to `1000`).
- `backup-last-run.toml` is replaced by `backup-state.toml`.

To migrate an existing host:

1. Install a static `restic` 0.18.0 or newer binary (for example
   `mise use -g restic`) and confirm with `holo system doctor`.
2. Store a repository password and keep an offline copy:

   ```sh
   holo env set RESTIC_PASSWORD
   ```

3. Optionally switch to direct-to-remote mode or GFS remote retention. If you
   previously used an `rclone crypt` remote solely for tar backup encryption
   and want to drop the extra `crypt` layer, point `backup_remote` at the
   underlying remote now, before creating your first Restic repository:

   ```sh
   holo config set backup_keep_local 0
   holo config set backup_keep_remote 0
   holo config set backup_keep_daily 7
   holo config set backup_keep_weekly 4
   holo config set backup_keep_monthly 6
   ```

4. Run a first backup, verify pack data on every repository you rely on, and
   confirm a restore preview works:

   ```sh
   holo backup create
   holo backup verify --read-data
   holo restore latest --dry-run
   ```

   If `backup_keep_local` is at least `1` and `backup_remote` is set, verify
   the remote repository too:

   ```sh
   holo backup verify --remote --read-data
   holo restore latest --remote --dry-run
   ```

   If you run scheduled backups, check `holo backup schedule show` and confirm
   that the systemd service can find static `restic` and `RESTIC_PASSWORD`.

5. Keep your old tar backups and a tool that can extract them until every
   repository you rely on passes `--read-data` verification and a recovery
   check. Once verified, you can remove old tar run folders from `backup_dir`
   and `backup_remote`, and remove the obsolete `backup-last-run.toml` file
   beside `config.toml`. If you created the Restic repository through an
   `rclone crypt` remote, keep `backup_remote` pointed at that `crypt` remote;
   switching it to the underlying remote hides the encrypted `<host>/repo`
   path unless you copy the repository out through the `crypt` remote and
   verify it at the new path first.

## Caddy template sets per-namespace TCP defaults

`holo update` raises the built-in Caddy template from version 8 to version 9
and adds three per-namespace TCP `sysctls` to the Caddy container:
`net.ipv4.tcp_slow_start_after_idle: "0"`, `net.ipv4.tcp_mtu_probing: "1"`,
and `net.ipv4.tcp_notsent_lowat: "131072"`. Your stored `http3` answer stays
the same. Run `holo docker up infra` to apply the update. Compose recreates
the Caddy container, which briefly interrupts direct routes.

- If you already set any of those keys under `sysctls` in
  `caddy/compose.local.yml`, your override wins and stays compatible. You can
  remove entries that match the new defaults.
- To restore a kernel default or choose another value, override that key in
  `caddy/compose.local.yml`. See
  [Container TCP defaults](caddy.md#container-tcp-defaults).

## Caddy template disables HTTP/3 by default

`holo update` raises the built-in Caddy template from version 7 to version 8
and adds an `http3` question that defaults to `false`. Existing unedited
Caddy files switch to `http3 = false`: holo omits `443/udp`, adds
`holo.caddy.servers.protocols: "h1 h2"`, and records
`# holo-answers: {"http3":false}` on line 3. Run `holo docker up infra` to
apply the update.

- If you already worked around HTTP/3 with
  `holo.caddy.servers.protocols: "h1 h2"` in `caddy/compose.local.yml`, that
  override stays compatible and you can now remove it.
- To keep HTTP/3 enabled on UDP 443, run:

  ```sh
  holo docker configure infra/caddy --set http3=true
  holo docker up infra
  ```

## Community templates cannot use `extends`

holo now rejects `extends` in community templates across every template
command, including `holo docker templates render` and `holo update`, because a
template must stay a single self-contained file. Existing deployed stacks and
hand-written `compose.yml` or `compose.local.yml` files are not affected. If a
community template used `extends` to share settings within one file, replace it
with standard YAML anchors (`x-common: &common` and `<<: *common`).

## Relative `XDG_CONFIG_HOME` is ignored

holo now ignores `XDG_CONFIG_HOME` when its value is a relative path and
falls back to `$HOME/.config`, following the XDG Base Directory
Specification. This affects both `config.toml` and backup schedule systemd
unit files. If you set a relative `XDG_CONFIG_HOME`, change it to an
absolute path or set `HOLO_CONFIG` directly.

## `locks` cannot be a symbolic link

`holo docker up`, `down`, and `config` now fail if the `locks` directory
inside your configuration directory is a symbolic link. Before, holo followed
a symlink at `<config_dir>/locks`. If you linked that folder, replace the
link with a real directory (mode `0700`) before running holo again.

## `up` and `config` refuse a broken service-folder link

`holo docker up` and `holo docker config` now fail when a visible link in
the stack folder points to a missing target. Before, holo skipped that
link, so `up` removed the containers of a linked service when its target
mount was down. If a stack has such a link, restore its target or mount
the filesystem to keep the service, or delete the link to remove it.
`holo docker down` works as before.

## `up` and `config` refuse a folder holo cannot enter

`holo docker up` and `holo docker config` now fail when holo cannot enter a
folder in the stack folder to look for its `compose.yml`. Before, holo left
that folder out, so `up` removed the containers of a service it could not
read. If a stack has such a folder, make it readable for holo, or move it
out of the stack folder, for example below `data_dir`. `holo docker down`
works as before.

## More time before autoheal restarts a template service

`holo update` raises the Dockflare template to version 9, Caddy to 6, and
autoheal to 5. Their healthchecks now allow more failures in a row before a
restart: 10 for cloudflared, 5 for the others. See
[Healthchecks of the templates](autoheal.md#healthchecks-of-the-templates).
Run `holo docker up infra` once. It recreates the containers whose
healthcheck changed, which drops the tunnel for a few seconds.

## `holo docker access` is removed

`holo docker access` no longer exists. Dockflare's own login protects its
UI. Give it a strong password, or
[turn the UI route off](dockflare.md#turn-the-ui-route-off).

- A route that the command set up keeps working. Its labels stay in the
  `compose.local.yml` of the Dockflare service, and Dockflare keeps
  applying them. To go back to the public route behind Dockflare's login,
  remove those labels and deploy again:

  ```sh
  holo docker override dockflare \
    --unset-label dockflare.enable \
    --unset-label dockflare.access.groups \
    --unset-label dockflare.access.policy \
    --unset-label dockflare.access.custom_rules \
    --unset-label dockflare.access.allowed_idps
  holo docker up infra
  ```

  If a label is not in the file, holo notes it and goes on.
- holo uses `CLOUDFLARE_API_TOKEN` only for the DNS records of direct
  routes now. It needs only `Zone: Zone: Read` and `Zone: DNS: Edit`. You
  can remove the Access permissions from the token.
- `holo update` raises the Dockflare template to version 8. Only a comment
  changes, so the service stays the same.

## Stricter host preference rules

holo stops when it loads a preference that breaks one of the new rules.
If the file contains that value, edit `config.toml` by hand before you run
holo again. If you set a `HOLO_*` variable with that value, correct it in
your shell.

- Write `public_domain` in lower case, for example `example.com`.
- Use only digits `0` to `9` for `uid`, `gid`, and `docker_gid`. For example,
  change `"+1000"` to `"1000"`. holo also refuses `4294967295`, which Linux
  reads as "leave the owner unchanged".
- Replace an `autoheal_label` that starts with `holo.` with a label such as
  `autoheal`. holo reserves `holo.` for its own labels.

## Notifications for scheduled backups

Schedules set by older versions still run backups and send no messages. To
turn on notifications, [set up Pushover](backup.md#get-backup-notifications)
and run `holo backup schedule daily` or `holo backup schedule weekly` again.
Use your usual day and time. holo sends a test message when it installs the
timer.

If you return to a version that does not support notifications, run
`holo backup schedule off` first. Unset `backup_notify` and `backup_min_free`
with `holo config unset`. Set the schedule again after you switch versions.

## Stacks inside other stacks

`holo backup create`, `holo stack add` and `holo stack new` refuse a stack
inside another registered stack. For the outer stack, `holo docker up` and
`holo docker down` fail if a container in its Compose project has a folder
label that points into the inner stack.

If one registered stack is inside another, move the inner stack outside all
registered stack folders. If it has running containers, stop them first with
`holo docker down <name>`. Run `holo stack rm <name>` to unregister the stack.
Move the folder and keep its name. Register it again with
`holo stack add <new path>`. If it had a custom name, pass it with `--name`.
If you stopped its containers, start them again with `holo docker up <name>`.

## Backup retention

The next `holo backup create` removes runs older than the newest healthy
run by default. holo 0.15.0 kept the two newest. If you want to keep more,
set `backup_keep_local` before you create a backup. This example keeps ten
healthy runs.

```sh
holo config set backup_keep_local 10
```

If you return to an older version of holo, run `holo backup schedule off`
first. Unset `backup_keep_local`, `backup_keep_remote` and `backup_remote`
with `holo config unset`. Older versions reject these keys in the
configuration file.

## App data folders

If an app data folder overlaps a registered stack, set `data_dir` outside the stacks. Move the app data there before your next backup or restore.

## Hidden Compose files

The Compose files that holo generates in each stack now start with a dot.

| Former name | New name |
| --- | --- |
| `compose.auto.yml` | `.compose.auto.yml` |
| `compose.auto.labels.yml` | `.compose.auto.labels.yml` |
| `compose.auto.ingress.yml` | `.compose.auto.ingress.yml` |

On the next `holo docker up`, `holo docker down` or `holo docker config` for
the stack, holo removes regular files with the former names. You do not need
to do anything. For each file it removes, holo logs a line such as:

```text
· removed compose.auto.yml: holo now writes .compose.auto.yml
```

## Template versions

`holo update` rewrites a managed template file that nobody edited to the
current version of its template. The rewrite can pass more than one version.
Then the notes of each version that it passes apply. See
[Updating holo](updating.md).

### Template networks: Dockflare 6, Caddy 4 and autoheal 3

The private networks of the `dockflare`, `caddy` and `autoheal` templates are
named `holo_<name>_internal`. Dockflare also has `holo_<name>_egress`. The
names do not depend on the name of the stack. Before Dockflare 6, Caddy 4
and autoheal 3, Compose named these networks after the stack, such as
`base_dockflare_internal`.

After `holo update` to these versions, run these commands for the stack
that holds the service. The routes are down between the two commands.

```sh
holo docker down <stack>
holo docker up <stack>
```

A plain `up` is not enough. Compose keeps the containers, removes their old
networks, and then cannot start them. `down` removes the old networks too.

### Dockflare template version 5

Version 5 adds a [healthcheck](autoheal.md#healthchecks-of-the-templates) to
each service. It starts cloudflared and the socket proxy with the flags that
the checks need. The next `holo docker up` recreates all four containers, so
every tunnel route drops for a moment.

An override of `command` in `compose.local.yml` replaces the whole list. If
you have one, copy the new flags into it.

### Dockflare template version 4

Version 4 turns the UI route on and makes it public, behind the login of
Dockflare. What the next `holo docker up` does depends on
`compose.local.yml`:

- No route labels: the route goes up at `dockflare.<public_domain>` with
  `public-default-bypass`. To keep it off, first run
  `holo docker override dockflare --label dockflare.enable=false`.
- Only `dockflare.enable: "true"`, from the version 3 steps that turned the
  route on by hand: the route moves from `authenticated-default` to
  `public-default-bypass` and becomes public. To keep it private, first run
  `holo docker override dockflare --label dockflare.access.groups=authenticated-default`.
- Labels from `holo docker access`: they set the policy and win over the
  labels of the template, so the route stays as it is.
- `public_domain` unset: `holo docker up`, `config` and `down` stop for the
  whole stack until you run `holo config set public_domain <domain>`.

### Dockflare template version 3

The next `holo docker up` after the update from version 2 recreates
Dockflare and cloudflared. So every tunnel route drops for a moment while
cloudflared restarts. Dockflare keeps its data.

Before the first `holo docker up` with version 3, look for these cases. Each
needs an override or a tunnel rule that you wrote by hand.

- A tunnel rule to `<name>:5000`. Version 3 lets cloudflared reach the UI
  even while the route is off, so such a rule starts to work. While version 2
  still runs, do these steps:
  1. Remove the rule where it comes from, or Dockflare publishes it again.
     It can be a manual rule in the Dockflare UI, or the `dockflare.*` or
     `holo.ingress` labels of a container. Apply a change of labels with
     `holo docker up`, so that the running container loses the labels too.
  2. Wait until Dockflare drops the rule after its grace period. Then delete
     any remaining entry in the tunnel public hostnames in the Cloudflare
     dashboard, including entries that you created by hand. No hostname must
     point to `<name>:5000`.

  If you cannot wait, follow
  [Stopping the route at once](dockflare.md#stopping-the-route-at-once).
- `network_mode` in an override of `<name>-cloudflared`. Version 3 lists
  networks for cloudflared, and Compose refuses both together. Remove
  `network_mode`.
- Networks in an override of `<name>-cloudflared`. Compose merges them with
  the networks of the template. So cloudflared now also joins `default` and
  `<name>_egress`.
- `dockflare.*` labels in an override of `<name>`. They merge with the
  labels of the template. With `dockflare.enable: "true"`, indexed routes
  such as `dockflare.0.hostname` now come with the route of the template to
  the UI. A singular `dockflare.access.group` loses to the
  `dockflare.access.groups` of the template, so set
  `dockflare.access.groups` instead.
- `holo.ingress` and `holo.port` in an override of `<name>`, from the advice
  of version 2. holo now plans no route from them, because the
  `dockflare.*` labels of the template win. But holo still puts Dockflare on
  `tunnel_network`. Remove both labels, and use the
  [UI route](dockflare.md#reach-the-ui-through-the-tunnel).

### The Dockflare socket proxy as root

A Dockflare service that an older holo created before the socket proxy ran
without root keeps `user: "0:0"` until you edit it. The current template
runs the proxy as `65534` with the group of the socket, `docker_gid`. Such a
service is older than managed template files, so `holo update` does not
change it. To get the current file, see
[Adopt a template service made before managed files](#adopt-a-template-service-made-before-managed-files).

### Caddy template version 3 and the DNS token

`holo update` raises the Caddy template to version 3. Its socket proxy gets
a [healthcheck](autoheal.md#healthchecks-of-the-templates), so the next
`holo docker up` recreates the proxy.

A token that you created for `holo docker access` before holo created DNS
records lacks `Zone: DNS: Edit`. Add it in the Cloudflare dashboard. If you
do not, `up` warns on each run of a stack with direct routes. See
[DNS records](caddy.md#dns-records).

### Autoheal template version 2

Version 2 of the autoheal template gives the socket proxy a healthcheck.

## Adopt a template service made before managed files

A service that an older holo created with `--template` has no
`# holo-template:` first line, so `holo update` does not update it. These
steps replace only its `compose.yml`:

1. Move your changes from `compose.yml` to `compose.local.yml`. Keep a copy
   of `compose.yml`.
2. Generate the managed file in a scratch stack, with its own configuration
   file. Then the names of the registered stacks do not get in the way. Use
   the template of the service, such as `dockflare`:

   ```sh
   mkdir -p /tmp/adopt && touch /tmp/adopt/.holo-stack
   export HOLO_CONFIG=/tmp/adopt/config.toml
   holo config set public_domain example.com   # any domain: the file reads it at deploy time
   holo stack add /tmp/adopt --name infra
   holo docker new <name> --template dockflare
   unset HOLO_CONFIG
   ```

3. Copy `/tmp/adopt/<name>/compose.yml` over the `compose.yml` of the
   service. Then delete `/tmp/adopt`.

`.disabled`, `compose.local.yml`, the other files of the service, and its
data in `data_dir` stay as they are. Run `holo docker up <stack>` to deploy
the new file.

## Move to the flat layout and the infra stack

Older holo versions kept services in `core/<name>` and `app/<name>`, and
allowed template services in any stack. holo now refuses a stack that still
has a `core/` or `app/` folder, with a hint to move its services. Move each
stack once:

1. In each stack, move every service folder from `core/<name>` or
   `app/<name>` up one level to `<name>`. Then remove `core/` and `app/`.
   The stack keeps its Compose project, so its containers stay.
2. Run `holo docker down <stack>` for each stack that holds a Dockflare,
   Caddy, or autoheal service. Do this before you move those folders,
   because their containers and networks use fixed names.
3. Run `holo stack new infra`. Move the Dockflare, Caddy, and autoheal
   folders into `<stacks_dir>/infra/`. If a stack is now empty, unregister
   it with `holo stack rm`.
4. Run `holo update`, which rewrites the template files. Then run
   `holo docker up`. It starts `infra` first and writes `.holo-stack` into
   the stacks that lack it.

The data in `data_dir`, the `compose.local.yml` overrides, the container
names, and the networks stay the same. No DNS record changes. Compose
recreates a container whose configuration names a path relative to its
service folder.

The Redis container of Dockflare starts with a new anonymous volume, which
holds only a cache. The old volume stays. `docker volume ls -f dangling=true`
lists it among any other unused volumes. Remove only that one, with
`docker volume rm <id>`.

## Local overrides

holo loads any `compose.local.yml` in a service folder. Before you upgrade
to a holo with local overrides, rename or remove any unrelated
`compose.local.yml`, such as a local development file.

## The old image prune

Older holo versions ran `docker image prune -a -f` for the whole host on
each `up`. holo now removes only the images that the stack replaced. See
[Replaced images](deploy.md#replaced-images). To remove the images that holo
leaves behind, run `docker image prune -a` by hand when nothing needs them.
