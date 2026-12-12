# Stacks

How to create, register, park and remove stacks, and how the infra stack works.

## What a stack holds

- One folder per service, each with a `compose.yml`. holo skips hidden
  folders and `lost+found`. If an enabled service's `compose.yml` is a
  broken link, `up` and `config` stop. Restore its target before deploying.
- `.holo-stack`: an empty marker file. Keep it.
- `compose.yml` in the stack folder: optional shared settings, loaded first.
  It must not set any field of `networks.default` other than its name.
- `.env`: optional stack variables. A key setting from `holo env` wins over
  the same name in `.env`.
- `.disabled`: an empty file that parks the stack.

## Commands

1. List stacks: `holo stack ls`. Each line shows `enabled` or `disabled`, the
   name and the path, and `(missing)` when the folder is gone.
2. Create a stack in `stacks_dir`: `holo stack new <name>`. Use lowercase
   letters, digits, `-` and `_`. The name is also the Compose project name.
3. Register a folder that exists: `holo stack add <name>` for a folder in
   `stacks_dir`, or `holo stack add <path>` with an absolute path. Add
   `holo stack add <path> --name <name>` to choose another name.
4. Park a stack: `holo stack disable <name>`. Its containers keep running
   until `holo docker down <name>`. Without stack names, `holo docker up`
   skips it.
5. Bring it back: `holo stack enable <name>`, then `holo docker up <name>`
   when the user asks.
6. Unregister a stack: `holo stack rm <name>`. Its files stay.
7. Check a stack: `holo docker config <name>`.

Without stack names, `holo docker up`, `holo docker down`, `holo docker config`
and `holo docker ls` act on every registered stack: `infra` first (last for
`down`), then the others in name order.

## The infra stack

- `infra` holds the services of the `dockflare`, `caddy` and `autoheal`
  templates and their helper containers. Each runs once per host and serves
  every stack.
- `holo docker new <name> --template caddy` puts the service in `infra`, and
  creates and registers `infra` when it is missing.
- `holo docker up` refuses a stack other than `infra` that holds an enabled
  service from one of these templates.
- Disabling `infra` stops `holo docker up` from starting or updating the
  tunnel, Caddy and autoheal.

## Never

- Never put an app in `infra` unless the user asks. Never put an infra
  template in another stack.
- Never create a stack folder by hand and skip registering it. holo ignores
  folders that are not registered.
- Never reuse a service name across stacks. Names must be unique on the host.
- Each stack gets its own Docker network (`<docker_network>_<stack>`). Run
  `holo agent networks` before linking services across stacks.
- Never run `holo stack rm <name>` or `holo stack disable <name>` unless the
  user asks.

## Check

- After any change, run `holo docker config <name>` and fix every warning.

Details: https://l3uddz.github.io/holo/stacks.html
