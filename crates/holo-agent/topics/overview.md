# holo for agents

How to change the holo stacks of this host safely.

holo manages Docker Compose stacks on one Linux host: Compose files, routes,
DNS records, preferences, key settings, backups and restores.

## Layout

- A stack is a folder with one folder per service. Each stack is one Compose
  project, named after its folder. `holo stack new <name>` creates a stack
  in `stacks_dir`.
- holo acts only on registered stacks, never on the current folder.
  `holo stack ls` shows their paths.
- A service is a folder in a stack that holds a `compose.yml`. Address it as
  `<service>`, or as `<stack>/<service>` when two stacks use that name.
- The infra stack, named `infra`, holds the host-wide services from the
  `dockflare`, `caddy` and `autoheal` templates. Put apps in other stacks.
- App data lives in `${HOLO_DATA_DIR}/<service>`, one folder per service.
  `data_dir` is a preference.
- A managed template file is a `compose.yml` whose first line starts with
  `# holo-template:`. `holo update` rewrites it. It comes from a built-in or
  a community template.
- `compose.local.yml` next to a `compose.yml` is the local override. It
  changes the service on this host only. holo never rewrites it.
- holo writes `.compose.auto.yml`, `.compose.auto.labels.yml`,
  `.compose.auto.networks.yml` and `.compose.auto.ingress.yml` in the stack
  folder on every deploy and check.

## Rules

- Never edit a managed template file or a `.compose.auto*.yml` file. Change
  the service in `compose.local.yml`, or with `holo docker override <service>`.
- Store secrets only with `holo env set <NAME>`, and use `${NAME}` in Compose
  files. Never print a secret, and never write one in a file.
- Use the `HOLO_*` variables in Compose files: `${HOLO_UID}`, `${HOLO_GID}`,
  `${HOLO_TIMEZONE}`, `${HOLO_DATA_DIR}`, `${HOLO_PUBLIC_DOMAIN}`. Every
  preference has one: `HOLO_` and the key in uppercase.
- Keep app data in `${HOLO_DATA_DIR}/<service>`, so a backup covers it.
- After every change, run `holo docker config <stack>`. Fix every error and
  warning before you go on.
- Deploy with `holo docker up <stack>` only when the user asks for it.
- Ask the user before `holo docker down`, before any restore, before
  `holo system btrfs nocow <service>` without `--dry-run`, and before you
  remove app data or a service folder.
- If the stack folders are in a git repository, never discard local changes
  to managed template files with `git reset --hard`, `git checkout` or
  `git stash`: they may be a `holo update` that is not committed yet.
- Agents run holo without a terminal. When `holo docker up` or
  `holo docker down` succeeds and the repository has changes to offer,
  holo prints the git commands without asking. Commit with git only
  when the user asks. Review the paths before you stage files.
- Make changes on a branch in the checkout that `holo stack ls` shows, not
  in a git worktree or another clone: holo never reads those. After the
  merge, switch back to the default branch and pull.
- When holo suggests `holo agent init`, ask the user before you run it. It
  adds holo's guidance to `AGENTS.md`, `CLAUDE.md` and `GEMINI.md` of the
  stacks repository.

## Find things

- `holo stack ls`: registered stacks, their state and path.
- `holo docker ls`: services and whether they are enabled.
- `holo config list`: preferences, their `HOLO_*` variables and values.
- `holo env list`: key settings, with masked values.
- `holo system doctor`: read-only host diagnostic checks (Docker, Compose,
  config, `env.toml` mode, `data_dir`, btrfs, `btrfs_nocow`, stacks, `rclone`,
  and credential presence).

## Topics

Run `holo agent <topic>` for the details. You can give several topics at once.

- `stacks`: create, register, enable, disable and remove stacks; the infra stack.
- `services`: add a service from an image, a built-in template or a community
  template, check it, disable it.
- `networks`: per-stack network isolation, `holo.networks` links, and when to ask.
- `overrides`: change a service on this host with `compose.local.yml`.
- `routes`: reach a service from the internet through the tunnel or Caddy.
- `env`: preferences with `holo config`, secrets with `holo env`.
- `backup`: backup rules, runs, verify, restore and the schedule.
- `update`: update holo, its plugins and the managed template files.

Details: https://l3uddz.github.io/holo/getting-started.html
