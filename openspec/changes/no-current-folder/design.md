# Design

## Context

See proposal.md for the motivation.

Today `Target` in `target.rs` holds three global options (`--dir`, `--stack`, `--all`) and resolves them against the current folder, through `Stack::locate(None, cwd)` and `stack::logical_cwd`. Single-stack commands use `single(selected)`. Each existing-service command calls `Stack::find(query)` on one stack, which accepts `name` or `group/name`. `holo docker new` takes a positional group and a separate `--port`. `holo stack add` resolves its argument from the current folder (`add_target`).

Service names are unique across registered stacks: `holo docker new` refuses a name that another registered stack uses, and `up`/`config` warn about duplicates that already exist.

## Goals / Non-Goals

**Goals:**
- Nothing on the command line resolves against the current folder, apart from `HOLO_CONFIG`, which the user sets themselves.
- One way to name a stack (a word), and one way to name a service (an address).

**Non-Goals:**
- The infra stack (#83).
- Changing what a deployment does once a stack is chosen.

## Decisions

### Stacks as positional words (holo-docker `lib.rs`, `target.rs`)

`Up`, `Down`, `Config` and `Ls` each take `stacks: Vec<String>` (value name `STACK`). `target::select(config, &names)`:
- No stack is registered: it fails with ``no stacks are registered; create one with `holo stack new <name>` or register one with `holo stack add <name>` ``.
- No names are given: it returns every registered stack, in name order.
- Names are given: it returns those stacks, in the order given, without duplicates. An unknown name fails with the list of registered names.

`Selected` keeps only the registered form (name and path), and each stack is still opened only when its turn comes. `each` and `list` stay as they are. The `step!("stack <name>")` line still appears when more than one stack runs.

The `Target` struct, its `hint()`, `option`, `shell_word`, the global options, `single` and `changes_one_stack` go away, each in the task that leaves it without a caller, so that no commit has dead code under `-D warnings`. `Stack::locate` becomes `Stack::open(path)`, which only checks that the path is a directory. `logical_cwd` (also used by `stacks.rs::add_target` until `stack add` changes), `has_services`, the upward search and the base-`compose.yml` fallback are removed, and the `Stack::name` doc that mentions `logical_cwd` changes. `clean` stays for `holo stack add` with an absolute path.

*Alternative:* keep `--stack`/`-s`. The maintainer chose words.

### Service addresses (holo-docker, new `address.rs`)

`Address::parse(text)` splits on `/` into one to three parts:
- `name`;
- `core/name` or `app/name`, which is a group;
- `<stack>/name`;
- `<stack>/<group>/name`.

Anything else is an error that shows the accepted forms. `address::find(config, &address)` opens the named stack, or every registered stack, in name order. An unknown stack name fails with the registered names. In each stack it collects the services whose name, and group if given, match, through `Stack::matching(name, group) -> Vec<Service>`, which replaces `Stack::find` (that one fails on zero or several matches, so it cannot serve a search across stacks).

The result decides what happens:
- **One match:** it returns `(stack name, Stack, Service)`.
- **No match:** ``no service named `<text>` in the registered stacks; see `holo docker ls` ``.
- **Several matches:** ``"`<text>` is ambiguous: use one of a/app/web, b/core/web"``.

A registered stack that `stacks::readable_services` cannot read (a missing directory, a directory that is not a stack such as an empty mount point, or a read error) is skipped with a `debug!` line. When nothing is found and a stack was skipped, the error names it, so a missing service never hides behind an unreadable stack.

`enable`, `disable`, `override` and `access` call it, and logs name the service by its full id `<stack>/<group>/<name>`. `override` and `access` resolve the address only after their own argument checks (the email and group of `access`, the flags of `override`), so those errors come first as today. They receive the resolved stack name, `Stack` and `Service` instead of a query.

### `holo docker new` (holo-docker `lib.rs`, `scaffold.rs`)

```text
holo docker new [<stack>/]<name> (--image <image> | --template <template>)
                [--core] [--public <port> | --private <port> | --direct <port>]
```

- **Arguments:** the positional `group` and `--port` are removed. `--public`, `--private` and `--direct` each take a `u16` from 1 to 65535 and conflict with each other and with `--template`. `--core` conflicts with nothing, and a template always uses `core`.
- **Address:** the target is parsed with the same `Address` parser. A `new` target may have one or two parts, so `<stack>/<group>/<name>` and `core/<name>` are refused with a hint to use `--core`.
- **Stack:** the stack given, or the only registered stack. When several stacks are registered and none is given, it fails with ``choose a stack: `holo docker new <stack>/<name>` (registered: a, b)``. With none registered, it fails with the `holo stack new` hint.
- **Checks:** the name checks and the cross-stack uniqueness check stay as they are.

*Alternative:* `--stack` on `new`. The maintainer chose `stack/service`.

### `ls` output (holo-docker `lib.rs`)

When more than one stack is listed, each line is `<state>  <stack>/<group>/<name>`. With one stack the line stays `<state>  <group>/<name>`. Both forms are valid addresses. `holo update --check` (`upgrade.rs`) names each managed file `<stack>/<group>/<name>` in the same way.

### `holo stack add` (holo-docker `stacks.rs`)

`dir` loses its default and becomes `target: String`. A bare name (no `/`, not `.` or `..`) is `<stacks_dir>/<name>`, as in #16. An absolute path is cleaned and used. Anything else fails with ``give a stack name in stacks_dir or an absolute path, such as /srv/media``.

### Reserved stack names (holo-docker `stacks.rs`)

`holo stack new` and `holo stack add` refuse a stack name (given, or taken from the directory) of `core` or `app` with ``the stack name `core` is reserved for the service group; choose another name``. The check is not in `holo-config`, so a config file that already registers such a stack still loads. A 2-part address beginning with `core/` or `app/` is then read as a group.

### Hints

A hint that is about one stack names it by its registered name, because a command without a stack now acts on every stack. Every hint:
- `upgrade.rs`: ``run `holo docker up <stack>` ``.
- `stacks.rs`, after `stack new`: ``add a service with `holo docker new <stack>/<service> --image <image>` ``. `NO_STACKS_DIR` suggests an absolute path such as `/srv/base` instead of `./base`. The `holo stack add {name}` hint of an existing folder stays, since a bare name still means `stacks_dir`.
- `target.rs`: `holo stack add <dir>` becomes `holo stack add <name>`.
- `lib.rs`:
  - The next steps after `new` with the Dockflare and Caddy templates, and after `enable` and `disable`: ``run `holo docker up <stack>` ``.
  - The autoheal next steps: ``run `holo docker up` `` (every stack, which is what the step means).
  - The Caddy hint for services: ``holo docker new <stack>/<name> --image <image> --direct <port>``.
  - The note of `up` on a stack without services: ``holo docker down <stack>``. `up` receives the stack's name for it.
- `overrides.rs`: the hints repeat the full id, such as ``holo docker override home/app/media``, and ``holo docker up <stack>`` and ``holo docker config <stack>``. The `option` field goes.
- `access.rs`: ``run `holo docker up <stack>` once the cause is fixed``.
- `dns_plan.rs`: ``then run `holo docker up <stack>` again``, with the registered name passed in.
- `deploy.rs`: ``run `holo docker config <stack>` for details``.

### Tests

A first, test-only commit registers each fixture's stack by its absolute path in `cli.rs`, `dns.rs`, `images.rs`, `access.rs` and `update.rs`, while the tests still run inside the stack. That changes the expected `holo stack ls` output, the `stack add .` tests, the "no stacks are registered" tests and the `config.toml` assertions. Once the search is gone, the fixtures run from an unrelated empty folder, which proves that holo ignores the current folder. Tests of the removed behaviour are deleted: the search, `--dir`, the hints for those options, `--all` with single-stack commands, and the symlinked `$PWD`. New tests cover stacks as words, addresses, `new`, `stack add` and the reserved names. `dns.rs`, `images.rs`, `access.rs` and `update.rs` register their stacks instead of using `--dir` or the current folder.

### Secrets

No secret is involved. Addresses and ids hold only stack and service names.

## Risks / Trade-offs

- [`holo docker up` and `holo docker down` with no stack now act on every registered stack, so `down` stops all of them.] → This is the maintainer's choice. Every step names the stack, and `holo docker down <stack>` limits it.
- [A user who types `holo docker ls` in a stack folder now sees every stack.] → The `<stack>/` prefix makes this clear.
- [The tests change a lot.] → The fixture registers its stack, which keeps most of them as they are.
- [The DNS check of a stack whose name matches a registered stack's resolved link target still applies.] → It stays, with registered links in its scenarios instead of `--dir`.
