## holo

holo manages the Docker Compose stacks in this repository. Its
documentation is at https://l3uddz.github.io/holo/.

- Run `holo agent` before you change anything, and `holo agent <topic>` for
  the task.
- holo acts only on the registered stack folders that `holo stack ls` shows,
  never on the current folder. The commands that add or change services
  write there, and `holo docker config <stack>` and `holo docker up <stack>`
  read from there.
- Make changes on a branch in that checkout, not in a git worktree, so that
  holo sees them. If your session starts in a worktree, still make stack
  changes in the checkout that `holo stack ls` shows. After the merge,
  switch back to the default branch and pull.
- Deploy with `holo docker up <stack>` only when the user asks.

holo writes this block, and `holo update` refreshes it. Put your own notes
outside it.
