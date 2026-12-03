# Coding agents

This page helps you let a coding agent, such as Claude Code or Codex,
change your stacks for you. You ask the agent in plain words, such as
"add a service for this image with a public route". The agent learns
holo's rules from `holo agent`.

## Tell the agent about holo

Add this line to the `AGENTS.md` (or `CLAUDE.md`) of the folder or
repository where the agent works on your stacks:

```markdown
Run `holo agent` before you change anything, and `holo agent <topic>` for the task.
```

The agent then runs `holo agent` and sees:

- what a stack, a service and a managed template file are;
- the rules it must follow, such as never editing managed template files,
  storing secrets only with `holo env set`, and checking each change with
  `holo docker config`;
- the facts of this host: the holo version, the configuration file, the
  preferences, the registered stacks, and the names of the key settings.

## Read a topic

Each topic gives the agent the exact commands for one kind of task:

```sh
holo agent services
holo agent overrides routes
```

| Topic | Task |
| --- | --- |
| `stacks` | Register, create, enable and disable stacks |
| `services` | Add, check, deploy and remove services |
| `overrides` | Change a service on this host with `compose.local.yml` |
| `routes` | Make a service reachable through the tunnel or Caddy |
| `env` | Preferences and key settings such as tokens |
| `backup` | Back up and restore app data and stack files |
| `update` | Update holo, its plugins and its template files |

## Details

- holo builds the texts into its binary. After `holo update`, the agent
  reads the instructions of the new version. Nothing in your repository
  goes stale.
- `holo agent` never prints the value of a key setting. It names only the
  variables that `holo env` holds. It does not ask Docker for anything.
- The texts tell the agent to deploy only when you ask, and to ask before
  `holo docker down`, a restore, or removing data.
- The instructions are for the agent. The pages of this site stay the
  reference for people, and each topic links to its page.

## If something goes wrong

- If the agent edits a managed template file, ask it to move the change to
  `compose.local.yml`. `holo update` rewrites managed files. See
  [Local overrides](services.md#local-overrides).
- If `holo agent <topic>` fails with `invalid value`, the error lists the
  topics that exist. Use one of them.
