# Proposal

## Why

The Dockflare, Caddy and autoheal templates create host-wide services. Each runs once per host and serves every stack: Dockflare and its cloudflared run the tunnel, Caddy serves the direct routes, and autoheal watches the containers of all stacks. Their socket proxies, Redis and cloudflared are helper services in the same `compose.yml`. Today holo puts them in any stack, next to the user's apps. On the test host the stack `base` holds Dockflare, autoheal and the app `ss`, so the controllers stop and start with that app. Nothing stops a second Dockflare or Caddy in another stack, and `holo docker up` gives no order, so the tunnel and the proxy can start after the apps that need them.

This change delivers GitHub issue #83.

## What Changes

- A fixed stack name, `infra`, holds the host-wide services. The name is not a preference.
- Each built-in template is either an infra template or not. `dockflare`, `caddy` and `autoheal` are infra templates. A later template, such as one for Plex, can be a normal template that goes into the user's stacks.
- `holo docker new [infra/]<name> --template <infra template>` always creates `core/<name>` in the stack `infra`. holo refuses another stack in the address. holo also refuses the template while a service of any registered stack already comes from it, so a host gets one of each.
- When `infra` is not registered, `holo docker new` with an infra template creates `<stacks_dir>/infra` and registers it, as `holo stack new infra` does. It does this only after every other check has passed. When the folder already exists, holo refuses with a hint to run `holo stack add infra`.
- Without a stack in the address, `holo docker new <name> --image <image>` no longer chooses `infra`. When `infra` is the only registered stack, holo fails with a hint to create a stack with `holo stack new <name>`.
- With no stack names, `holo docker up`, `config` and `ls` act on `infra` first, and `holo docker down` acts on it last. The other stacks keep name order. Stacks named on the command line keep the order given.
- `holo docker up` and `holo docker access` refuse a stack other than `infra` that holds an enabled service from an infra template. The error names the service and the steps to move it. `holo docker config` validates such a stack with a warning, and `holo docker down` stops it as before, so the user can move the service.
- The next steps after `holo docker new` name `holo docker up infra`. The comments of the three templates name the `infra` stack where they say which stack to deploy. The template versions rise from Dockflare 6, Caddy 4 and autoheal 3 to 7, 5 and 4. The changes are comments only, so `holo update` rewrites the files and no container changes.
- The README describes the infra stack and the move of existing template services into it.

No option or preference is added or removed. `holo stack new infra` and `holo stack add infra` stay allowed.

### Non-goals

- Re-marking DNS records. holo marks only the records of direct routes, with the stack and service that the route belongs to. Template services have no direct route of their own, so moving them changes no record.
- Moving existing services automatically. The user moves the folder, as the README describes.
- A preference for the name of the infra stack.
- Checks inside `infra`, such as two copies of a template made by hand, or an app in `infra`.
- Rules for normal templates. None exists yet.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `stack-selection`: the order of `infra` when no stack is named.
- `service-management`: infra templates, the infra stack made on demand, the default stack of `holo docker new`, and the next steps after a Dockflare or Caddy template.
- `stack-deployment`: `up` and `access` refuse an infra template service outside `infra`, and `config` warns about it.

## Impact

- `crates/holo-docker`: a new `infra.rs`, and changes to `lib.rs`, `target.rs`, `stacks.rs`, `scaffold.rs`, `deploy.rs`, `access.rs` and the three templates.
- `crates/holo`: `main.rs` passes the config to `holo docker` by value, because `new` can now register a stack.
- The end-to-end tests in `crates/holo/tests/cli.rs` and `access.rs`.
- README and AGENTS.md.

Existing stacks without template services deploy the same way. A stack that holds a Dockflare, Caddy or autoheal service outside `infra` no longer deploys with `up` until the user moves the service. The README gets a migration note:

1. Run `holo docker down <stack>`.
2. Run `holo stack new infra`.
3. Move each `core/<template service>` folder of that stack into `<stacks_dir>/infra/core/`.
4. Run `holo docker up`. It starts `infra` first.

The data in `data_dir`, the `compose.local.yml` overrides, the container names and the networks stay the same. This is because the template networks have fixed `holo_` names and the shared networks come from preferences. The Compose project of the moved services changes to `infra`. Docker keeps the old anonymous volume of the Redis container, which holds only a cache. The README says how to find and remove it.
