# Services

This page helps you add a service to a stack, change a service on one host,
and keep managed template files as holo created them. For other terms, see
[Words holo uses](README.md#words-holo-uses).

A service is a folder in a stack that holds a `compose.yml`. You name a
service by its address: its name, such as `plex`, or `<stack>/<name>`, such
as `media/plex`, when two stacks have that name.

## Add a service: `holo docker new`

```sh
holo docker new whoami --image traefik/whoami:v1.10
```

Without a stack in the address, holo uses the only registered stack apart
from `infra`. If you have more stacks, name one: `holo docker new
media/whoami`.

holo creates `whoami/compose.yml` from its general template for images:

- The container runs as `uid` and `gid` from `holo config`.
- It uses the time zone from `timezone`.
- It keeps its data in `${HOLO_DATA_DIR}/whoami`.
- It restarts unless you stop it.
- Its hostname is `whoami.internal`. Other containers in the same stack (or
  connected with `holo.networks`; see [Networks](networks.md)) reach it by
  this name.

Until you set `uid` and `gid`, Compose stops with a hint such as
`run holo config set uid <uid>`. The file is yours to edit afterwards. holo
still adds its labels and network when it deploys. To change the service on
one host only, use a [local override](#local-overrides).

### Names

A service name must be a lowercase DNS label: lowercase letters, digits,
and `-`, 2 to 55 characters. It must start and end with a letter or digit,
so `<name>.internal` is a valid hostname that Docker accepts. A service
from a built-in template has at most 50 characters, because its helper names, such
as `<name>-socket-proxy`, must stay valid hostnames too. holo refuses the names `core` and
`app`, because older holo versions used folders with those names. holo never
overwrites a service that already exists. A template service also defines
helper services, such as `autoheal-socket-proxy` beside `autoheal`. holo
refuses a new name that one of them already uses in the same stack. holo
does not read the Compose service names in the files you write. Keep them
unique within a stack: Compose merges two services of one name without a
warning.

### Which stack

If more than one stack other than `infra` is registered, name the stack
first:

```sh
holo docker new media/whoami --image traefik/whoami:v1.10
```

Without a stack name, holo never picks `infra`.

### Give the service a route

Add `--public <port>` or `--private <port>` to give the new service a tunnel
route on that container port. Add `--direct <port>` for a direct route
through Caddy. For example:

```sh
holo docker new whoami --image traefik/whoami:v1.10 --public 80
```

holo writes the labels `holo.ingress` and `holo.port`. See
[Routes](routes.md).

### Use a built-in template

Instead of `--image`, `--template <template>` creates the service from a
built-in template:

- `dockflare`: see [Dockflare](dockflare.md).
- `caddy`: see [Caddy](caddy.md).
- `autoheal`: see [Autoheal](autoheal.md).

These three are infra templates. Each creates a service for the whole host,
which goes to the [infra stack](stacks.md#the-infra-stack). A template takes
no `--public`, `--private`, or `--direct`. The same name rules apply. The
`caddy` template asks whether to enable HTTP/3 (off by default); pass
`--set http3=true` or `--set http3=false` on `holo docker new`, or change it
later with `holo docker configure caddy`.

### Use a community template

`--template` also takes the name of a community template. `holo docker
templates` lists them. See [Community templates](templates.md).

## Conventions that holo checks

`holo docker config` and `holo docker up` warn when a service breaks one of
these conventions. The general template follows all of them. A warning
never stops the command, and it never shows a value.

| Check | The service should |
| --- | --- |
| `user` | Set `user:`, such as `"${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}"`, so it does not run as root. This form stops with the way out when `uid` or `gid` is not set |
| `mounts` | Keep writable bind mounts under `data_dir/<service folder>` or the stack folder, so `holo backup` covers them. A helper container, such as `web-db`, keeps its data in the folder of its service, such as `data_dir/web/db`. holo does not check a Unix socket, such as the Docker socket, because it holds no data. holo warns about a socket path that is missing or whose details it cannot read |
| `secrets` | Read a secret as `${NAME}` from [`holo env`](configuration.md), not as a literal value. holo checks `environment` keys, in a map or a `KEY=value` list, with `TOKEN`, `PASSWORD`, `PASSWD`, `SECRET`, `KEY` or `APIKEY` as a word, apart from keys that end in `_FILE` |
| `literals` | Write `${HOLO_TIMEZONE}` and `${HOLO_UID}:${HOLO_GID}` instead of the same values as text, so they follow the preferences |

If a service needs an exception, such as an image that must start as root,
turn that check off with a label on the service:

```yaml
labels:
  holo.check.user: "false"
```

holo does not check the services of its built-in templates, because holo
writes them. It checks the services of community templates.

## Disable btrfs copy-on-write for database folders

Databases such as SQLite and PostgreSQL rewrite small pages in place. On a
btrfs filesystem with copy-on-write enabled, those writes can split a large
database file into tens of thousands of fragments and slow down queries.

To tell holo to mark one or more database folders as `nodatacow` (`+C`) on
btrfs, add the `holo.btrfs.nocow` label with absolute container directory
paths, one per line:

```yaml
labels:
  holo.btrfs.nocow: |
    /config/Library/Application Support/Plex Media Server/Plug-in Support/Databases
```

- Set `holo.btrfs.nocow` to `none` or an empty string (for example in
  `compose.local.yml`) to turn it off for one host.
- holo matches each path against the longest container mount target across all
  mounts (`volumes` binds, named volumes, read-only binds, and `tmpfs`). It
  acts only when the winning mount is a writable bind inside `data_dir`.
- On non-btrfs filesystems, holo validates the label syntax and does nothing
  else, with no warning or extra folder.
- On btrfs, `holo docker up` creates missing declared folders with mode `0750`
  (owned by the user who runs holo) and sets `+C` on the declared folder and
  its existing subfolders before starting containers. Parent folders above the
  declared path do not receive `+C`.
- On btrfs, setting `+C` on a folder applies only to new files created inside
  it; existing files stay copy-on-write. If `holo docker up` finds existing
  files without `+C`, it leaves them untouched and warns you to run:

```sh
holo system btrfs nocow media/plex --dry-run
holo system btrfs nocow media/plex
```

`holo system btrfs nocow <service>` stops containers that bind the target
folder, copies the folder without reflinks into a private `0700` `+C` staging
folder, verifies `+C`, file counts, and sizes, swaps it into place atomically,
and restarts the containers. Do not run overlapping deployments or other
writers against the service's folders while a migration runs; pass `--keep-old`
if you want to verify the service before removing the old copy. It removes the
old copy after every stopped container restarts cleanly, unless you pass
`--keep-old` (in which case the old copy stays under
`<data_dir>/.<service>.nocow-old-<time>/`, or in a
`<parent>/.<basename>.nocow-old-<time>/data` sibling if moving across
filesystems or subvolumes returns `EXDEV`; check the retained path that holo
prints and remove it with `sudo` when you no longer need it).

### Btrfs `nodatacow` trade-offs

Turning on `+C` for a folder changes how btrfs handles files inside that
folder:

- **No btrfs compression:** files use their full uncompressed size on disk.
  Make sure `data_dir` has room for both the uncompressed database and one
  temporary copy during `holo system btrfs nocow`.
- **No btrfs per-block data checksums or multi-device data self-healing:**
  btrfs keeps metadata checksums on, and `holo backup` still compresses,
  encrypts, and verifies every snapshot in its Restic repository.
- **Snapshot backups:** while `holo backup create` holds a temporary read-only
  btrfs snapshot of `data_dir`, blocks written during that snapshot do a
  one-time copy-on-write. Once holo deletes the snapshot, unshared blocks
  return to in-place writes.

## Local overrides

A local override is the file `compose.local.yml` in a service folder. It
changes that service on this host without editing `compose.yml`. Use it, for
example, for a service from a template or from a stack repository that
several hosts share.

- holo includes it after `compose.yml`, as one entry:
  `- path: [./web/compose.yml, ./web/compose.local.yml]`. Compose merges
  the two files with its usual rules for more than one file.
- `!reset` removes a field, as in `labels: !reset {}`. `!override` replaces
  one. It needs Docker Compose v2.24.4 or later; an older Compose merges the
  field without an error.
- Relative paths in it start from the service folder.
- holo does not load `compose.override.yml` for services.
- If several hosts deploy the stack from one repository, add
  `compose.local.yml` to the `.gitignore` of the repository.
- `holo -v docker config` shows each include that has an override.

To change the file, use `holo docker override`.

## Change a service on one host: `holo docker override`

`holo docker override <service>` changes `compose.local.yml` for the
service. Give the service by its address.

### With flags

With flags, holo sets or removes labels and environment variables, and opens
no editor:

```sh
holo docker override web --label holo.ingress=private
holo docker override web --env TZ=UTC --unset-label holo.port
```

- `--label KEY=VALUE` and `--env KEY=VALUE` set an entry. `--unset-label KEY`
  and `--unset-env KEY` remove one. You can give each flag more than once.
  If the file is missing, holo creates it.
- holo changes only the lines of those entries and keeps every other line,
  including comments.
- holo writes the entries under the Compose service that has the name of
  the service folder. To change another Compose service in the same folder,
  such as `<name>-redis` of the Dockflare template, add
  `--compose-service <name>`. If the stack does not define that name, the
  check fails, and holo restores the old file.
- An unset removes the entry only from `compose.local.yml`. A label or
  variable that `compose.yml` sets still applies. To change it, set it to
  another value, or reset it in the editor with `!reset`.
- If an unset removes the last entry of a service, holo also removes the
  service from the file. If nothing else is left, holo deletes the file. A
  comment keeps the file.
- holo writes a value exactly as you give it, in double quotes. Compose
  still reads `${NAME}` in it. Write `$$` for a literal `$`. If a `$` starts
  a broken `${`, the check fails with `invalid interpolation format for` and
  the field, and holo hides the value.
- holo rewrites a plain value such as `A: 001` as the string `"001"`, even
  when its text stays the same. Compose can read the plain value as another
  type.
- holo never logs a value, only the keys.

Do not put secrets in `compose.local.yml`, because it is plain text. Store
a secret with `holo env set NAME`, and write `--env NAME='${NAME}'`.

### Without flags

Without flags, holo opens the file in your editor: the one that `VISUAL`
names, else `EDITOR`, else `vi`, skipping empty or whitespace-only values.

- If the file is missing, holo first creates it with a commented starting
  point. If you save nothing, holo removes it again.
- holo runs the variable as shell text, so it can hold flags. A graphical
  editor must wait until you close the file, for example `code --wait`.
- While the editor is open, it handles Ctrl-C and `Ctrl-\` itself, and
  signals already ignored by the parent stay ignored.
- If a terminal hangup (SIGHUP) or a termination signal (SIGTERM)
  interrupts the session, holo forwards the signal to stop the editor
  cleanly, reports the signal, and skips validation. It removes an unchanged
  starting file that it created and keeps your saved edits.
- After a successful edit, holo validates the stack. If validation fails,
  holo keeps your edit and tells you to run the command again to fix it.

### After the change

With flags, holo then validates the stack, as `holo docker config` does. If
the stack is not valid, holo restores the old file. Then it validates the
stack again so that the generated `.compose.auto*.yml` files match it.
The error says whether the stack also fails without the change.

Then run `holo docker up <stack>` to apply the change.

## Managed template files

A `compose.yml` that `--template` created is a managed template file. Its
first line records the template, its version, the service name, and the
SHA-256 checksum of the rest of the file:

```text
# holo-template: template=dockflare version=1 service=dockflare sha256=<64 hex digits>
```

When a newer holo has a newer version of the template, `holo update`
rewrites the file. See [Updating holo](updating.md).

- Keep the file and its first line as they are.
- Put your changes in `compose.local.yml` next to it. holo never changes
  that file.
- If you remove the first line, the file is no longer managed, and
  `holo update` leaves it alone.

The first line of a file from a [community template](templates.md) also
records the repository, and its version is a release, such as `1.4.0`. The
third line holds your answers to the questions of the template. To change
them, run `holo docker configure <service>`.

A service that an older holo created with `--template` has no first line of
this kind. To make it managed, see
[Upgrade notes](upgrade-notes.md#adopt-a-template-service-made-before-managed-files).

## If something goes wrong

- If holo warns that a service breaks a convention, change the service as
  the warning says, or turn that check off with its label. See
  [Conventions that holo checks](#conventions-that-holo-checks).
- If holo refuses to edit `compose.local.yml` with flags, the file has
  something that holo cannot edit line by line. holo changes nothing. The
  error names the line and tells you to use the editor. holo refuses:
  - A link to the file or its folder.
  - Labels written as a list (`- a=1`) or a flow map (`{a: 1}`).
  - `!reset`, and inherited entries (`<<: *defaults`).
  - A YAML `|+` or `>+` block scalar (multi-line string) anywhere in the
    file.
  - A `|` or `>` block scalar on the last lines of a file that has no line
    end at its end, when holo would add lines after it. Add a line end at
    the end of the file, or use the editor.
  - A quoted value that goes on over several lines.
  - A `|` or `>` block scalar whose `|` or `>` stands alone on its line. Put
    it after the key, as in `TOKEN: |`, or use the editor.
  - A byte order mark (invisible bytes some editors put at the start of a
    file), a top-level list (`- ...`), or a `services:` key that does not
    start at the left margin.
  - A comment, or a line of only spaces, that would join a block scalar
    above it when `--unset-label` or `--unset-env` removes the lines
    between them. Use the editor.
- If every edit fails the check, the stack was already not valid. The check
  covers the whole stack. Run `holo docker config` to see why.
- If Compose stops with `run holo config set uid <uid>` or `gid <gid>`, set
  those preferences.
- If `holo docker new` says that a stack `is not a stack`, its folder has
  no service, no `compose.yml` and no `.holo-stack`. If the stack is on
  another filesystem, mount it. Otherwise run `holo stack rm <name>`.
- If `holo docker new` refuses a name, the name breaks the name rules above,
  another registered stack uses it, the service already exists, or a
  template service in the same stack uses it for a helper.
