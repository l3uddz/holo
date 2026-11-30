# Proposal

## Why

The Dockflare, Caddy and autoheal templates create host-wide services. Each runs once per host and serves every stack:

- Dockflare and its cloudflared run the tunnel.
- Caddy serves the direct routes.
- autoheal watches the containers of all stacks.

Their socket proxies, Redis and cloudflared are helper services in the same `compose.yml`.

Today holo puts these services in any stack, next to the user's apps. On the test host the stack `base` holds Dockflare, autoheal and the app `ss`, so the controllers stop and start with that app. Nothing stops a second Dockflare or Caddy in another stack. `holo docker up` gives no order, so the tunnel and the proxy can start after the apps that need them.

Inside a stack, services live in two folders, `core/` and `app/`. Their only job is to deploy `core` before `app`. With the host-wide services in their own stack that starts first, the groups add a level to every path and address (`media/app/plex`) and the `--core` option, and give nothing back. The maintainer wants them gone: a service lives at `<stack>/<service>`, such as `infra/dockflare` or `media/plex`.

This change delivers GitHub issue #83.

## What Changes

### Flat stack layout

- A service is a visible folder in the stack root that holds a `compose.yml`: `<stack>/<name>/compose.yml`. The `.disabled` marker and `compose.local.yml` stay in that folder. The optional base `compose.yml` stays in the stack root.
- `compose.auto.yml` includes the enabled services as `./<name>/compose.yml`, sorted by the byte order of that path.
- A service id is `<name>`. With several stacks, it is `<stack>/<name>`. `holo docker ls` and `holo update --check` print `<stack>/<name>` where they printed `<stack>/<group>/<name>`.
- A service address is `<name>` or `<stack>/<name>`. The forms with a group go.
- `holo docker new [<stack>/]<name>` creates `<stack>/<name>/compose.yml`. The `--core` option goes.
- An empty marker file `.holo-stack` in the stack root tells an empty stack apart from an empty mount point. Today the empty `core/` and `app/` folders do that. `holo stack new` creates the stack folder with the marker and no subfolders. `holo stack add` and `holo docker up` write the marker into a stack that has a service or a base `compose.yml` but no marker. holo skips `lost+found` in the stack root.
- `holo docker new` refuses the service names `core` and `app`.
- The stack names `core` and `app` are no longer reserved.
- holo refuses a stack that still has a `core/` or `app/` folder without a `compose.yml` of its own. The error says to move each service folder up one level and remove the old folders. holo does not read the old layout.

### Infra stack

- A fixed stack name, `infra`, holds the host-wide services. The name is not a preference.
- Each built-in template is either an infra template or not. `dockflare`, `caddy` and `autoheal` are infra templates. A later template, such as one for Plex, can be a normal template. A normal template may run several times on a host, each copy with its own name.
- `holo docker new [infra/]<name> --template <infra template>` always creates `infra/<name>`. holo refuses another stack in the address. It also refuses the template while a service of any registered stack comes from it, so a host has one of each.
- When `infra` is not registered, `holo docker new` with an infra template creates `<stacks_dir>/infra` and registers it, as `holo stack new infra` does. It does this only after every other check has passed.
- Without a stack in the address, `holo docker new <name> --image <image>` no longer chooses `infra`.
- With no stack names, `holo docker up`, `config` and `ls` act on `infra` first. `holo docker down` acts on it last. Stacks named on the command line keep the order given.
- `holo docker up` and `holo docker access` refuse a stack other than `infra` that holds an enabled service from an infra template. `config` warns about it, and `down` works as before.
- The next steps after `holo docker new` name `holo docker up infra`. The template comments name the infra stack where they say which stack to deploy. The template versions rise from Dockflare 6, Caddy 4 and autoheal 3 to 7, 5 and 4. Only comments change.

No preference is added or removed. One option is removed: `holo docker new --core`.

### Non-goals

- Re-marking DNS records. holo marks only the records of direct routes, as `holo: stack=<stack> service=<name>`, with no group. Moving a service folder up one level, or a template service into `infra`, changes no marker.
- Moving services automatically, or reading the old layout.
- A preference for the name of the infra stack.
- Checks inside `infra`, such as an app in `infra` or two copies of a template made by hand.
- Rules for normal templates. None exists yet.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-selection`: the flat layout, the stack marker, the old-layout refusal, the order of `infra`, and the removal of the reserved names.
- `service-management`: service ids and addresses without groups, `new` without `--core`, infra templates, the infra stack made on demand, and the next steps.
- `compose-generation`: the include paths and their order.
- `stack-deployment`: the empty-stack rule with the marker, and the refusal of infra template services outside `infra`.
- `direct-dns`: service folders without `compose.yml`, and stacks that cannot be read, in the flat layout.
- `cloudflare-access`, `service-ingress` and `updates`: service ids and examples without groups.

## Impact

- `crates/holo-docker`:
  - a new `infra.rs`;
  - `stack.rs` loses `Group` and gains the marker and the old-layout check;
  - changes to `address.rs`, `lib.rs`, `target.rs`, `stacks.rs`, `scaffold.rs`, `compose.rs`, `deploy.rs`, `access.rs`, `dns.rs`, `upgrade.rs`, `overrides.rs`, and the three templates.
- `crates/holo`:
  - `main.rs` passes the config to `holo docker` by value, because `new` can now register a stack;
  - every end-to-end test fixture moves to the flat layout.
- README and AGENTS.md. The Compatibility section of AGENTS.md pins the flat layout in place of `core/*` and `app/*`.

Existing stacks no longer deploy until they move to the flat layout. holo has no users besides the test host, so the change is not marked breaking. The README gets a migration note:

1. Move each service folder up one level, from `<stack>/core/<name>` or `<stack>/app/<name>` to `<stack>/<name>`. Then remove the empty `core/` and `app/` folders. The new holo refuses every command on the old layout, but flattening keeps the Compose project.
2. Run `holo docker down <stack>` for each stack that holds a Dockflare, Caddy or autoheal service.
3. Run `holo stack new infra`, and move the Dockflare, Caddy and autoheal folders into it. Unregister a stack that is now empty with `holo stack rm`.
4. Run `holo update`, which rewrites the template comments, and then `holo docker up`, which starts `infra` first.

Data in `data_dir`, `compose.local.yml` overrides, container names, the template networks and the shared networks stay the same. A stack that only flattens keeps its Compose project. Compose may recreate a container whose configuration names a path relative to its folder, because that path moved. A service that moves into `infra` changes its Compose project, so step 1 stops it first. Docker keeps the old anonymous volume of the Dockflare Redis container, which holds only a cache. The README says how to remove it.
