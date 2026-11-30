# Design

## Context

A stack is a registered folder. Its name is the Compose project. Since #75, `holo docker up`, `down`, `config` and `ls` act on every registered stack in name order when no name is given. `holo docker new` puts a template service into `core/` of the stack in the address, or of the only registered stack. Managed template files start with `# holo-template: template=<t> version=<n> service=<name> sha256=<hex>`, which `managed.rs` reads.

The maintainer decided:

- The stack name is the fixed name `infra`.
- Infra templates always go to `infra`. Today these are `dockflare`, `caddy` and `autoheal`, with their helpers: the socket proxies, Redis and cloudflared. A later template, such as Plex, can be a normal one.
- A host gets one service of each infra template.
- With no stack names, `up` runs `infra` first and `down` runs it last.
- `up` refuses an infra template service outside `infra`.
- On the test host, `ss` moves to a new stack `media`, and `base` becomes `infra`.

## Goals / Non-Goals

Goals: the decisions above, with errors that say what to do, and a README migration note.

Non-goals: see the proposal. Notably, no DNS record changes. holo marks only direct-route records, as `holo: stack=<stack> service=<service>` of the routed service. No template service has a direct route of its own: Caddy carries `holo.ingress.controller: direct`, not `holo.ingress: direct`, and Dockflare's own UI route is a tunnel route that Dockflare manages. So moving a template service changes no marker. The test host has no direct route at all.

## Decisions

### Which templates are infra templates

`Template::is_infra()` in `scaffold.rs` matches on every variant without a wildcard. A new template therefore has to state whether it is an infra template. All three current templates return `true`. The rules below apply only to infra templates. A normal template keeps today's `new` rules. A later Plex template, for example, can have several services on one host. Each has its own name, so its data folder, container and hostname differ too.

### Which services come from a template

A service comes from a template when `managed::inspect` finds a header in its `compose.yml` and the header's template name is a known template. This holds also when the user edited the body. A file without the header, or with an unknown template name, does not count. The new module `crates/holo-docker/src/infra.rs` owns this test. The module also holds:

- `NAME = "infra"`;
- `existing(config, template)`: the first service of any registered stack, enabled or disabled, that comes from the template. Its full id is `<stack>/<group>/<name>`. As in `stacks::services_elsewhere`, it skips a stack that is missing or cannot be read, with a `debug!` line.
- `misplaced(stack)`: the enabled services of one stack that come from an infra template. Disabled services count for `existing`, because enabling one makes a second copy. They do not count for `misplaced`, because `up` does not deploy them.
- `check(name, stack)`: the refusal for `up` and `access`, which passes for the stack `infra`.
- `ensure(config)`: the infra stack for `new`, which registers it when needed.

### The `new` command

`new_service` in `lib.rs` keeps one path. For an infra template it chooses the stack through `infra.rs`, and the checks run in this order:

1. The address names no stack, or names `infra`. Otherwise holo fails with: "the <t> template runs once per host in the infra stack; leave out the stack: `holo docker new <name> --template <t>`".
2. No registered stack has a service from the template. Otherwise holo fails with: "this host already has a <t> service: <id>; a host runs one".
3. The Dockflare `public_domain` check, as today.
4. The name is a lowercase DNS label. holo checks this with `stack::is_dns_label`, which `scaffold::create` also uses, so that the check runs before anything is created.
5. No registered stack has a service of that name, as today. `stacks::services_elsewhere` takes the root to leave out as an `Option`, because `infra` may not exist yet. When `infra` exists, `scaffold::create` checks its own groups, as today.
6. `infra::ensure` returns the registered `infra`. If `infra` is not registered, `ensure` creates `<stacks_dir>/infra` with `core/` and `app/` and registers it. It reuses the creation part of `stacks::new_stack`, which is split from the part that logs. It logs `✓ created and registered stack infra at <path> for the host-wide services`. The errors stay as `holo stack new` has them: no `stacks_dir`, a folder that already exists (with the hint `holo stack add infra`), and another stack that is already Compose project `infra`.
7. `scaffold::create`. If it fails after step 6, the empty stack `infra` stays registered. holo has logged that, and the stack is ready for the next try.

Because `new` can register a stack, `holo_docker::run` takes the `Config` by value, as `run_stack` already does. `main.rs` changes to match.

For `--image`, and later for normal templates, `only_stack` leaves `infra` out. It picks the only other registered stack. If there are several, it fails with their names. If `infra` is the only one, it fails with: "the infra stack holds the host-wide services; create a stack for apps with `holo stack new <name>`, or name it: `holo docker new infra/<name>`". An explicit `infra/<name> --image` stays allowed.

### Order

`target::select(config, names, order)` gets an `Order` with the values `InfraFirst` and `InfraLast`. With no names it moves `infra` to the front or the back, and the rest keep name order. Named stacks keep the order given, because the user chose it. `up`, `config` and `ls` use `InfraFirst`, and `down` uses `InfraLast`. With several stacks, `ls` prints `infra/...` lines first.

### The refusal on up and access

`Deployment::up` calls `infra::check` before anything else. This covers `holo docker up` and the deploy step of `holo docker access`. `access::checks` also calls it right after it finds the service. This way `access` fails before any Cloudflare call or question. The error names every misplaced service and the steps:

> stack base holds base/core/dockflare from the dockflare template, which runs only in the infra stack; to move it: run `holo docker down base`, run `holo stack new infra` unless infra is registered, move <path of core/dockflare> into infra's core/ folder, then run `holo docker up`

`holo docker config <stack>` runs `infra::misplaced` and logs the same facts as a `warn!`, then validates as before. `holo docker down` does not check, because the move needs it. With no names, `up` stops at the refused stack, like any failure. Because `infra` runs first, the controllers are then already up.

### The template comments

The comments in the templates name a bare `holo docker up` where the user deploys the service itself. These become `holo docker up infra`:

- dockflare: "Before `holo docker up infra`" and "Then run `holo docker up infra`". The lines about `up`, `config` and `down` stopping without the tunnel variables say "the infra stack". The override example keeps `holo docker override __NAME__` and then runs `holo docker up infra`.
- caddy and autoheal: "Before `holo docker up infra`".
- Lines where a bare `up` is right stay as they are. These are the DNS records made by `up` of each stack, the warnings, and autoheal's "`holo docker up` recreates the containers of every stack".

Each template says once that holo keeps it in the infra stack. The versions rise to Dockflare 7, Caddy 5 and autoheal 4, and `template_versions_match_their_text` pins the new hashes. Only comments change, so the resolved Compose configuration stays the same and `up` recreates no container. The next steps in `lib.rs` already name the stack, which is now `infra`. Caddy's step 5 changes from `holo docker new <stack of caddy>/<name>` to `holo docker new <stack>/<name>`, because apps do not belong in `infra`.

### Secrets

Nothing new handles a secret. The errors and logs name stacks, service ids, template names and paths only.

## Risks / Trade-offs

- A host with a template service outside `infra` stops deploying that stack until the user moves it. This is the maintainer's choice. The error and the README give the steps. holo has no users yet besides the test host.
- Moving a service changes its Compose project. `down` in the old stack removes the containers, and `up` in `infra` creates them again. This is a short outage of the tunnel and the proxy. Redis gets a new anonymous volume, and the old one stays dangling. It holds only Dockflare's cache, because Dockflare keeps its state in `data_dir`.
- `existing` skips stacks it cannot read, so a second copy can hide behind a stack that is missing. The skip matches the other cross-stack checks and is logged at debug level.

## Migration Plan

README, as a migration note for any host:

1. Run `holo docker down <stack>`.
2. Run `holo stack new infra`.
3. Move each `core/<template service>` folder of that stack into `<stacks_dir>/infra/core/`.
4. Run `holo docker up`. It starts `infra` first.
5. Optional: remove the old Redis volume with `docker volume ls -f dangling=true` and `docker volume rm <id>`.

The test host follows the maintainer's layout. Run this only after asking, because it stops the tunnel for a short time:

1. Run `holo update` to the release.
2. Run `holo docker down base`.
3. Run `holo stack new media`, then move `~/holo/base/app/ss` into `~/holo/media/app/`. If `ss` reads values from `base/.env`, copy them first.
4. Run `holo stack rm base`, `mv ~/holo/base ~/holo/infra`, and `holo stack add infra`.
5. Run `holo docker up`.
6. Check the containers, cloudflared, and the routes.
