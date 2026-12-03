# Updating holo

How to update holo, its plugins and the managed template files.

## See what an update changes

Run `holo update --check`. It changes nothing. It shows one line for holo,
each plugin and each template file (`<stack>/<service>`), ending in:

- `up to date`: nothing to do.
- `-> <version>`: `holo update` installs or rewrites it.
- `edited`: a template file at an older version that someone edited by
  hand. `holo update` leaves it alone.
- `failed`, `broken`, `invalid tag` or `unknown template`: report it to the
  user.

`--check` compares template files with the templates of the installed holo.
So when the holo line shows `-> <version>`, `holo update` can still rewrite
a template file shown as `up to date`.

## Update

Update only when the user asks.

1. Run `holo update`. It updates holo first, then each plugin installed with
   `holo plugin add <name> <repo>`, then the managed template files.
2. holo never deploys by itself. For each rewritten file it names the stack.
   Run `holo docker config <stack>`, then `holo docker up <stack>` when the
   user asks.
3. If the stack folders are in a git repository, tell the user that holo
   rewrote tracked files and does not commit them. Commit the rewritten
   `compose.yml` files, as the repository's own rules say. Until then, a
   `git reset --hard`, `git checkout` or `git stash` puts the old template
   versions back, and the next `holo docker up` deploys them and recreates
   those containers.

## Template files

- A managed template file starts with `# holo-template:` and records the
  template, its version, the service and a checksum.
- `holo update` rewrites it when the template has a newer version. Every
  change made in that file is lost, so never edit it. Put changes in
  `compose.local.yml` with `holo docker override <service>`.
- holo never changes `compose.local.yml`, `.disabled`, or a file without the
  `# holo-template:` first line.
- For an `edited` file: copy the changes you want to keep into
  `compose.local.yml`, then run `holo update --force` when the user agrees.
  `--force` replaces every edited template file.

## Plugins

- `holo plugin ls`: installed plugins.
- `holo plugin add <name> <repo>`: install one from a GitHub repository,
  given as owner/name. Only when the user asks.
- `holo plugin rm <name>`: remove one. Only when the user asks.

## Never

- Never edit a managed template file or remove its first line.
- Never run `holo update --force` without the user's agreement.
- Never print a GitHub token. holo reads `GITHUB_TOKEN` or `GH_TOKEN`.

Details: https://l3uddz.github.io/holo/updating.html
