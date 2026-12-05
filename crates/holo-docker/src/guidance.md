## holo

holo manages the Docker Compose stacks in this repository.

- Run `holo agent` before you change anything, and `holo agent <topic>` for
  the task.
- holo acts only on the registered stack folders that `holo stack ls` shows,
  never on the current folder. `holo docker new` and `holo docker override`
  write there, and `holo docker config` and `holo docker up` read from there.
- Make changes on a branch in that checkout, not in a git worktree, so that
  holo sees them. After the merge, switch back to the default branch and
  pull.
- Deploy with `holo docker up` only when the user asks.

holo writes this block, and `holo update` refreshes it. Put your own notes
outside it.
