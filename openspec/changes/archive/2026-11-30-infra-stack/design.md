# Design

## Context

A stack is a registered folder. Its name is the Compose project. Services live in `core/<name>` and `app/<name>`, and `compose.auto.yml` includes `core` before `app`. Since #75:

- `holo docker up`, `down`, `config` and `ls` act on every registered stack in name order when no name is given;
- addresses are `name`, `group/name`, `stack/name` or `stack/group/name`;
- `holo docker new` puts a template service into `core/` of the stack in the address, or of the only registered stack.

Managed template files start with `# holo-template: template=<t> version=<n> service=<name> sha256=<hex>`, which `managed.rs` reads.

The maintainer decided:

- **Infra stack.** The host-wide services go in one stack with the fixed name `infra`.
  - Infra templates always go to `infra`. Today these are `dockflare`, `caddy` and `autoheal`, with their helpers: the socket proxies, Redis and cloudflared.
  - A later template, such as Plex, can be a normal one and may run several times.
  - A host gets one service of each infra template.
- **Order.** With no stack names, `up` runs `infra` first and `down` runs it last.
- **Refusal.** `up` refuses an infra template service outside `infra`.
- **Flat layout.** The `core/` and `app/` folders go. Services sit at `<stack>/<name>`, such as `infra/dockflare` and `media/plex`. holo does not read the old layout, and the user moves folders by hand.
- **Test host.** `base` becomes `infra`, with `dockflare` and `autoheal`. `ss` moves to a new stack `media`.

## Goals / Non-Goals

Goals: the decisions above, errors that say what to do, and a README migration note. Non-goals: see the proposal.

DNS needs no change of markers. holo marks only direct-route records, as `holo: stack=<stack> service=<name>`, without a group. No template service has a direct route of its own:

- Caddy carries `holo.ingress.controller: direct`, not `holo.ingress: direct`.
- Dockflare's UI route is a tunnel route that Dockflare manages.

The test host has no direct route.

## Decisions

### Flat layout (`stack.rs`)

`Group` goes away. A service is a visible entry in the stack root that is a folder holding `compose.yml`, followed through links as today. Its id is its name.

- `Stack::services` returns the services sorted by the byte order of `<name>/compose.yml`.
- `Service::compose_path` is `<name>/compose.yml`, and `local_path` is `<name>/compose.local.yml`.
- `Stack::matching(name)` loses its group argument.

Files in the root are never services:

- the base `compose.yml`;
- `compose.auto.yml` and `compose.auto.ingress.yml`;
- `.env`;
- `.holo-stack`.

A folder in the root without `compose.yml` is no service. Where holo today counts a `core`/`app` folder without `compose.yml` (the strict reads for DNS), it now counts any visible folder in the root without `compose.yml`. The DNS rules then keep their meaning. A folder the user keeps for other reasons, such as `backup/`, at worst keeps a DNS record with that name, which is the safe side.

holo skips hidden folders and `lost+found` in the root, as it skips hidden folders today. `lost+found` is the folder that a filesystem keeps in its root, readable only by root. A stack that is a filesystem root would otherwise fail every strict read. Any other folder that holo may not enter makes the stack one that cannot be read, as a group folder holo may not enter does today.

**What a stack is.** Today a `core/` or `app/` folder tells a new, empty stack apart from an empty mount point. The direct-DNS rules and `up` rely on that difference:

- an empty mount point deletes no record;
- a new stack counts as a stack without services.

The flat layout needs another sign: an empty file `.holo-stack` in the stack root. The sign must live inside the folder, so that it is hidden along with the folder's contents when a mount is not up. `Stack::is_stack()` is the one test for "is a stack". It is true when the root has `.holo-stack`, a base `compose.yml`, or at least one service. Today it is true for a group folder or a base file.

holo writes the marker in these cases, and never removes it:

- `holo stack new` creates the stack with it.
- `holo stack add` writes it once the directory has passed `is_stack`.
- `holo docker up` writes it before it deploys a stack that lacks it and has a service or a base `compose.yml`. This covers stacks that an older holo registered.

holo never writes the marker into a directory that has no service, no base file and no marker, such as an empty mount point. So:

- an empty directory stays "no stack", as it is today;
- a new stack is an empty stack;
- a stack keeps counting as a stack after its last service is removed, as the empty group folders made it count today.

`holo stack add` keeps refusing a directory that is no stack, and its error names `holo stack new`. Because a single folder without `compose.yml` no longer counts, `holo stack add /srv` of an unrelated folder fails too.

**Old layout.** `Stack::open` fails when the root has a `core` or `app` folder without a `compose.yml` of its own. The error is:

> <path> uses the old core/ and app/ folders; move each service folder in them up one level into <path>, then remove core/ and app/

A hand-made service named `core` or `app` holds its `compose.yml`, so it does not trigger the error. `holo docker new` refuses the names `core` and `app`, so that a half-made service folder never looks like the old layout. Every command that opens the stack fails with this error:

- `up`, `down`, `config` and `ls`;
- `new` and `stack add`;
- the cross-stack reads, which skip the stack as "cannot be read", as today.

**Compose files (`compose.rs`).** The include entries become `./<name>/compose.yml`, or the `path` list with `./<name>/compose.local.yml`. They are sorted by path. Compose loads included files independently, so the order changes nothing at runtime.

**Addresses (`address.rs`).** An address is `<name>` or `<stack>/<name>`. Any other form fails with "use <name> or <stack>/<name>". `Found::id` is `<stack>/<name>`. Ambiguity is now possible only across stacks.

**Stack names (`stacks.rs`).** `check_reserved` goes, because an address no longer has a group. `enclosing_stack` changes: a directory is a service folder when it holds a `compose.yml` and its parent is a registered stack (compared by canonical path) or holds `.holo-stack`. Any parent with services would not work here. Under that rule, `~/holo/infra/compose.yml`, a base file, makes `~/holo` look like a stack with the service `infra`, and `holo stack add infra` would fail. The error stays "register that stack instead". `remove_created`, the rollback of `holo stack new`, removes the marker file before the folder.

**Scaffold (`scaffold.rs`).** `create(stack, name, source)` writes `<root>/<name>/compose.yml` and refuses an existing folder of that name. The `--image` template's first comment line becomes `# <name>: created by holo docker new`. That file is not managed, so no version changes.

**`--core` (`lib.rs`).** The flag goes. clap rejects it as an unknown argument.

### Which templates are infra templates

`Template::is_infra()` in `scaffold.rs` matches on every variant without a wildcard. A new template therefore has to state whether it is an infra template. All three current templates return `true`. The rules below apply only to infra templates. A normal template keeps the `new` rules of `--image`. It may have several services on one host. Each has its own name, so its data folder, container and hostname differ too.

### Which services come from a template

A service comes from a template when `managed::inspect` finds a header in its `compose.yml` and the header names a known template. This holds also when the user edited the body. A file without the header, or with an unknown template name, does not count.

`managed::inspect` fails for a malformed header or for a managed file behind a link. `up` does not read the header today. So both uses below skip such a service with a `debug!` line, and do not fail. An app with a broken header therefore never blocks `up` or `new`.

The new module `crates/holo-docker/src/infra.rs` owns this test. It also holds:

- `NAME = "infra"`.
- `existing(config, template)`: the first service of any registered stack, enabled or disabled, that comes from the template, by its id `<stack>/<name>`. It skips a stack that is missing or cannot be read, with a `debug!` line, as `stacks::services_elsewhere` does. Disabled services count, because enabling one makes a second copy.
- `misplaced(stack)`: the enabled services of one stack that come from an infra template. Disabled services do not count here, because `up` does not deploy them.
- `check(name, stack)`: the refusal for `up` and `access`. It passes for the stack `infra`.
- `ensure(config)`: the infra stack for `new`, which registers it when needed.

### The `new` command

`new_service` in `lib.rs` keeps one path. For an infra template, `new_target` does not use `target::unknown`, `ensure_registered` or `only_stack`. Instead `infra.rs` chooses the stack, so `infra/caddy` with `infra` unregistered, and `caddy` with no stack registered at all, both reach step 6. The checks run in this order:

1. The address names no stack, or names `infra`. Otherwise holo fails with: "the <t> template runs once per host in the infra stack; leave out the stack: `holo docker new <name> --template <t>`".
2. No registered stack has a service from the template. Otherwise holo fails with: "this host already has a <t> service: <stack>/<name>; a host runs one".
3. The Dockflare `public_domain` check, as today.
4. The name is a lowercase DNS label. holo checks this with `stack::is_dns_label`, which `scaffold::create` also uses, so the check runs before anything is created.
5. No registered stack has a service of that name, as today. `stacks::services_elsewhere` takes the root to leave out as an `Option`, because `infra` may not exist yet. When `infra` exists, `scaffold::create` checks its own folders.
6. `infra::ensure` returns the registered `infra`. When `infra` is not registered, it creates `<stacks_dir>/infra` with `.holo-stack` and registers it. It reuses the creating part of `stacks::new_stack`, which is split from the part that logs. It logs `✓ created and registered stack infra at <path> for the host-wide services`. The errors stay as `holo stack new` has them:
   - no `stacks_dir`;
   - a folder that already exists, with the hint `holo stack add infra`;
   - another stack that is already Compose project `infra`.
7. `scaffold::create`. If it fails after step 6, the empty stack `infra` stays registered. holo has logged that, and the next try uses it. The spec states this one exception to "creates nothing".

Because `new` can register a stack, `holo_docker::run` takes the `Config` by value, as `run_stack` already does. `main.rs` changes to match.

For `--image`, and later for normal templates, `only_stack` leaves `infra` out:

- With one other registered stack, holo picks it.
- With several, holo fails with their names, without `infra`.
- When `infra` is the only one, holo fails with: "the infra stack holds the host-wide services; create a stack for apps with `holo stack new <name>`, or name it: `holo docker new infra/<name>`".

An explicit `infra/<name> --image` stays allowed.

### Order (`target.rs`)

`target::select(config, names, order)` gets an `Order` with the values `InfraFirst` and `InfraLast`. With no names, it moves `infra` to the front or the back, and the rest keep name order. Named stacks keep the order given, because the user chose it.

- `up`, `config` and `ls` use `InfraFirst`.
- `down` uses `InfraLast`.

With several stacks, `ls` prints the `infra/...` lines first.

### The refusal on up and access

`Deployment::new` already runs `docker context inspect` when `docker_gid` is unset. So the check runs before it:

- `lib.rs::up` calls `infra::check` before `Deployment::new`. This also comes before the empty-stack note.
- `access::checks` calls it right after it finds the service, before `Client::new`, so `access` fails before any Cloudflare call or question. The deploy step of `access` uses the same stack, so it needs no second check.

The error names every misplaced service and the steps:

> stack base holds base/dockflare from the dockflare template, which runs only in the infra stack; to move it, run `holo docker down base`, run `holo stack new infra` unless infra is registered, move <path of dockflare> into the infra stack's folder, then run `holo docker up`

`holo docker config <stack>` calls `infra::misplaced` in `lib.rs`, logs the same facts as a `warn!`, then validates as before. `holo docker down` does not check, because the move needs it.

With no names, `up` stops at the refused stack, like any failure. Because `infra` runs first, the controllers are already up by then. `holo update` keeps its hint "run `holo docker up <stack>`". For a misplaced service, that `up` then gives the move steps.

### Template comments

The comments name a bare `holo docker up` where the user deploys the service itself. These become `holo docker up infra`:

- **dockflare.**
  - "Before `holo docker up infra`" and "Then run `holo docker up infra`".
  - The lines about `up`, `config` and `down` stopping without the tunnel variables say "the infra stack".
  - The override example keeps `holo docker override __NAME__`, then runs `holo docker up infra`.
- **caddy and autoheal.** "Before `holo docker up infra`".

Lines where a bare `up` is right stay as they are:

- the DNS records made by `up` of each stack;
- the warnings;
- autoheal's "`holo docker up` recreates the containers of every stack".

Each template says once that holo keeps it in the infra stack. The versions rise to Dockflare 7, Caddy 5 and autoheal 4. `template_versions_match_their_text` pins the new hashes, and the end-to-end tests that pin `version=` follow. Only comments change, so the resolved Compose configuration stays the same.

The next steps in `lib.rs` already name the stack, which is now `infra`. Caddy's step 5 changes from `holo docker new <caddy's stack>/<name>` to `holo docker new <stack>/<name>`, because apps do not belong in `infra`.

### Tests

Every commit passes `mise run ci`, because merge commits keep each one in `main`'s history. The layout commit moves all fixtures to the flat layout at once. That covers:

- `cli.rs`, `access.rs`, `dns.rs`, `images.rs` and `update.rs`;
- the unit tests in `stack.rs`, `compose.rs`, `address.rs`, `scaffold.rs`, `stacks.rs`, `upgrade.rs` and `dns.rs`.

The infra commits then do the following:

- They give the fixtures a stack registered as `infra` where they create or hold a template service. These are `cli.rs`, `access.rs` and `update.rs`'s `probe`.
- They set `HOME` or `stacks_dir` where `new --template` may create `infra`.
- They change the pinned next-step lines to `holo docker up infra` in the commit that moves the templates to `infra`.

clippy denies dead code, so each new function arrives in the commit of its first caller.

### Secrets

Nothing new handles a secret. The errors and logs name stacks, service ids, template names and paths only.

## Risks / Trade-offs

- **Old layout.** Every existing stack stops working until the user flattens it. This is the maintainer's choice. holo has no users besides the test host, and the error says what to do.
- **Template services outside `infra`.** A host with one stops deploying that stack until the user moves the service. The error and the README give the steps.
- **Compose project change.** Moving a service to another stack changes its Compose project. This applies to the template services that move into `infra`, and to `ss` on the test host.
  - `down` in the old stack removes their containers, and `up` in the new one creates them again. This is a short outage.
  - Named volumes and project networks get new names and start empty. Template services use only bind mounts in `data_dir` and networks with fixed `holo_` names.
  - Redis gets a new anonymous volume, and the old one stays dangling. It holds only Dockflare's cache, because Dockflare keeps its state in `data_dir`.
  - `down` must come before the move. Otherwise the containers with fixed names and the template networks still belong to the old project, and `up` in the new one conflicts with them.
- **Folder move.** Compose recreates a container when a path in its configuration changes. This is the case for a bind mount relative to the service folder, which moved one level up.
- **Hidden duplicates.** `existing` skips stacks and services it cannot read, so a second copy can hide behind them. This includes a stack that still has the old layout on a half-migrated host. The skip matches the other cross-stack checks and is logged at debug level.
- **Marker removed.** A user may delete `.holo-stack` from an empty stack. That stack then counts as no stack, which is the safe side: DNS deletes no record for it, and `up` runs as for an empty directory today. The next `up` with a service writes the marker again.

## Migration Plan

README, as a migration note for any host. The new holo refuses every command on a stack with the old layout, `down` included. So the user flattens the stacks first. Flattening keeps the Compose project, so `down` after it stops the same containers.

1. In each stack, move every service folder from `core/<name>` or `app/<name>` to `<name>`, then remove `core/` and `app/`.
2. Run `holo docker down <stack>` for each stack that holds a Dockflare, Caddy or autoheal service. Do this before moving those folders.
3. Run `holo stack new infra`, and move the Dockflare, Caddy and autoheal folders into `<stacks_dir>/infra/`. Run `holo stack rm <stack>` for a stack that is now empty and no longer needed.
4. Run `holo update`, which rewrites the template comments, then `holo docker up`. It starts `infra` first and writes `.holo-stack` into the stacks that lack it.
5. Optional: list dangling volumes with `docker volume ls -f dangling=true`. Find the one that the old Redis container used, and remove only that one with `docker volume rm <id>`. The list can hold volumes of other programs.

**Test host.** Run this only after asking, because it stops the tunnel and `ss` for a short time. holo 0.9 still reads the old layout, so `down` runs with it before anything moves.

1. Read only:
   - list the volumes and networks of project `base` with `docker volume ls --filter label=com.docker.compose.project=base` and `docker network ls --filter label=com.docker.compose.project=base`;
   - check that `ss` keeps its data in `data_dir` and needs no named volume;
   - check whether `~/holo/base` has a base `compose.yml` or a `.env` that `ss` reads.
2. With holo 0.9, run `holo docker down base`.
3. Move `~/holo/base/app/ss` to `~/holo/media/ss`, with the values that `ss` reads from `base/.env` copied to `media/.env`.
4. Move `~/holo/base/core/dockflare` and `core/autoheal` to `~/holo/base/`. Remove `core/` and `app/`, and rename `~/holo/base` to `~/holo/infra`.
5. Run `holo stack rm base`, then `holo update` to the release. The template step finds no registered stack.
6. Run `holo stack add infra` and `holo stack add media`, which write `.holo-stack`. Then run `holo update` again to rewrite the template comments, and `holo docker up`.
7. Check the containers, cloudflared, the routes and `ss`. Remove the dangling Redis volume after asking.
