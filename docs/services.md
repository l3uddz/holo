# Services

- **Local overrides.** A regular `compose.local.yml` in a service directory
  changes that service on this host without editing its `compose.yml`, for
  example one that came from a template or a shared stack repository. holo
  includes it after `compose.yml` as one entry
  (`- path: [./web/compose.yml, ./web/compose.local.yml]`), so
  Compose merges the two with its usual rules for multiple files, where
  `!reset` removes a setting (`labels: !reset {}`) and `!override` replaces
  one. Relative paths in it resolve from the service
  directory. holo does not load `compose.override.yml` for services. If
  several hosts deploy the stack from one repository, add
  `compose.local.yml` to its `.gitignore`. `holo -v docker config` shows
  each include that has an override.

### Changing a service on one host: `holo docker override`

`holo docker override <service>` changes the service's `compose.local.yml`
(see local overrides above). The service is given as for `enable`.

**With flags**, holo sets or removes labels and environment variables
without an editor:

```sh
holo docker override web --label holo.ingress=private
holo docker override web --env TZ=UTC --unset-label holo.port
```

- `--label KEY=VALUE` and `--env KEY=VALUE` set an entry, and
  `--unset-label KEY` and `--unset-env KEY` remove one. Each flag may repeat.
  holo creates the file when it is missing.
- holo changes only the lines of those entries, and keeps every other line,
  comments included. Entries go under the Compose service whose name is the
  service directory's name. To change another one in the same directory,
  such as `<name>-redis` of the Dockflare template, add
  `--compose-service <name>`. A name the stack doesn't define fails the
  check, and holo puts the file back.
- **An unset removes only holo's entry.** A label or variable that the
  service's `compose.yml` sets stays. To change it, set it to another value,
  or reset it in the editor with `!reset`.
- When an unset removes a service's last entry, holo also removes the
  service from the file, and deletes the file when nothing else is left in
  it. A comment keeps it.
- A value is written exactly as given, in double quotes, so Compose still
  reads `${NAME}` in it. Write `$$` for a literal `$`.
- **Secrets** don't belong in `compose.local.yml`, which is plain text. Store
  them with `holo env set NAME`, and write `--env NAME='${NAME}'`.
- holo never logs a value, only the keys.
- A plain value such as `A: 001` is rewritten as the string `"001"`, even
  when its text is the same, because Compose may read the plain value as
  another type.
- holo refuses a file it can't edit line by line, and changes nothing. That
  includes:
  - a link to the file or its directory;
  - labels written as a list (`- a=1`) or a flow map (`{a: 1}`);
  - `!reset`, and inherited entries (`<<: *defaults`);
  - a `|+` or `>+` block scalar anywhere in the file.

  The error names the line, and says to use the editor.
- Then holo validates the stack, as `holo docker config` does. **If that
  fails, holo puts the file back as it was** and checks the stack again, so
  the generated `compose.auto*.yml` files match it. The error says whether
  the stack also fails without the change. Validation covers the whole
  stack, so a stack that is already invalid refuses every edit. Run
  `holo docker config` to see why.

**Without flags**, holo opens the file in your editor: the one `VISUAL`
names, else `EDITOR`, else `vi`.

- If the file is missing, holo first creates it with a commented starting
  point. When you save nothing, holo removes it again.
- holo runs the variable as shell text, so it may hold options. A graphical
  editor must wait until you close the file, for example `code --wait`.
- After the editor exits, holo validates the stack. It keeps your edit even
  when validation fails, and says to run the command again to fix it.

Then run `holo docker up <stack>` to apply the change.

### Adding a service: `holo docker new`

`holo docker new whoami --image traefik/whoami:v1.10` creates
`whoami/compose.yml` from holo's opinionated template: the container runs
as `uid`/`gid` from `holo config`, uses `timezone`, keeps its data in
`${HOLO_DATA_DIR}/whoami`, and restarts unless stopped. Its hostname is
`whoami.internal`, the name other containers on the stack's network use to
reach it. Compose stops with a hint such as `run holo config set uid <uid>`
until those preferences are set. The file is yours to edit afterwards; holo
still adds its labels and network when it deploys. For changes on one host
only, use a `compose.local.yml` next to it (see local overrides above).

Names must be lowercase DNS labels (letters, digits and `-`, at most 63
characters, starting and ending with a letter or digit), so `<name>.internal`
is a valid hostname. `core` and `app` are not allowed, because older holo
versions used folders of these names. An existing service is never
overwritten.

When more than one stack other than `infra` is registered, name the stack
first: `holo docker new media/whoami …`. Without a name, holo never picks
`infra`.

Add `--public <port>` or `--private <port>` to give the new service a
tunnel route on that container port, or `--direct <port>` for a
[direct route](#direct-routes-holo-docker-new---template-caddy):
`holo docker new whoami --image traefik/whoami:v1.10 --public 80`
writes the `holo.ingress` and `holo.port` labels described below.

Instead of `--image`, `--template <template>` creates the service from a
built-in template: `dockflare` ([below](#dockflare-holo-docker-new---template-dockflare)),
`caddy` ([below](#direct-routes-holo-docker-new---template-caddy)) or
`autoheal` ([below](#autoheal-holo-docker-new---template-autoheal)).
These three are infra templates: each makes a host-wide service, which
goes to the [infra stack](#the-infra-stack). A template takes no `--public`,
`--private` or `--direct`, and the same name rules apply.

#### Managed template files

A `compose.yml` made with `--template` is managed by holo. Its first line
records the template, the template's version, the service name, and the
SHA-256 checksum of the rest of the file:

```text
# holo-template: template=dockflare version=1 service=dockflare sha256=<64 hex digits>
```

When a newer holo has a newer version of the template, `holo update` rewrites
the file ([Updating](#updating-holo-update)). Leave the file and its first
line as they are, and put your changes in `compose.local.yml` next to it,
which holo never changes. A file whose first line is removed is no longer
managed, and `holo update` leaves it alone.
