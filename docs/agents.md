# Coding agents

This page helps you let a coding agent, such as Claude Code or Codex,
change your stacks for you. You ask the agent in plain words, such as
"add a service for this image with a public route". The agent learns
holo's rules from `holo agent`.

## Tell the agent about holo

Run this command once:

```sh
holo agent init
```

holo writes its guidance for coding agents into the git repository that
holds your stacks. If a stack is not in a git repository, holo uses
`stacks_dir` when the stack is inside it. holo changes three files:

- `AGENTS.md` gets a block of holo's guidance. If the file exists, holo
  adds the block at the end and leaves your text as it is.
- `CLAUDE.md` gets the line `@AGENTS.md`, and `GEMINI.md` gets the line
  `@./AGENTS.md`. With these lines, Claude Code and Gemini CLI read
  `AGENTS.md` too. holo leaves a file alone when it already has the line or
  is a link.

You see one line for each file that holo creates or changes. When the
guidance is already there, holo says that it is up to date.

The block starts with `<!-- holo-agent-guidance version=<n> -->`, where
`<n>` is the version of the guidance, and ends
with `<!-- /holo-agent-guidance -->`. It links to this documentation and
tells the agent to:

- run `holo agent` before it changes anything;
- work on the stack folders that `holo stack ls` shows, because holo never
  acts on the current folder;
- make changes on a branch in that checkout, not in a git worktree;
- deploy only when you ask.

You don't have to run the command yourself. After `holo docker up` or
`holo docker down` succeeds, holo offers it once for each repository that
has no block yet. See
[Keep stacks in git](deploy.md#keep-stacks-in-git).

The agent then runs `holo agent` and sees:

- what a stack, a service and a managed template file are;
- the rules it must follow, such as never editing managed template files,
  storing secrets only with `holo env set`, and checking each change with
  `holo docker config`;
- the facts of this host: the holo version, the configuration file, the
  preferences, the registered stacks, and the names of the key settings.

## Make changes on a branch

holo reads and writes the stack folders that `holo stack ls` shows. A
change in another checkout of the same repository, such as a git worktree,
does not reach holo. For a change that you deploy:

1. Create a branch in the checkout that `holo stack ls` shows, such as
   `git -C ~/holo switch -c add-web`.
2. Make the change, check it with `holo docker config <stack>`, and deploy
   it with `holo docker up <stack>`.
3. Commit the change and open a pull request.
4. After the merge, switch back with `git -C ~/holo switch main`, and pull.

If holo runs inside a worktree of that repository, it warns and names the
folder that it acts on.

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
| `networks` | Per-stack network isolation, [link networks](README.md#words-holo-uses), and when to ask you |
| `overrides` | Change a service on this host with `compose.local.yml` |
| `routes` | Make a service reachable through the tunnel or Caddy |
| `env` | Preferences and key settings such as tokens |
| `backup` | Back up and restore app data and stack files |
| `update` | Update holo, its plugins and its template files |

## Details

- holo builds the texts into its binary. After `holo update`, the agent
  reads the instructions of the new version.
- holo writes the guidance block, and `holo update` replaces an older block
  with the one of the new version. Put your own notes outside the block,
  because holo replaces everything between its two marker lines.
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
- If `holo agent init` says that `AGENTS.md` is a link, holo writes no file
  through a link. Replace the link with a regular file, or add the block to
  the file it points to yourself.
- If `holo agent init` says that `AGENTS.md` has a start line without an
  end line, or more than one block, fix or remove the block, then run the
  command again.
- If holo warns that a folder is another checkout of the repository of a
  stack, the agent works in a git worktree. holo acts on the folder that the
  warning names, not on the worktree. Ask the agent to move its change to a
  branch in that folder. See [Make changes on a branch](#make-changes-on-a-branch).
- If `holo agent init` says that a stack has no folder for the agent
  guidance, the stack is outside every git repository and outside
  `stacks_dir`. Put it in a git repository, or add the guidance yourself.
