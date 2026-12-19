# Updating holo

How to update holo, its plugins, the managed template files and holo's
guidance block in `AGENTS.md`.

## See what an update changes

Run `holo update --check`. It changes nothing. It shows one line for holo,
each plugin, each template file (`<stack>/<service>`) and each `AGENTS.md`
with holo's guidance block (`guidance <version>`), ending in:

- `up to date`: nothing to do.
- `-> <version>`: `holo update` installs or rewrites it.
- `edited`: a template file at an older version that someone edited by
  hand. `holo update` leaves it alone.
- `needs answers`: the new release of a community template needs an answer.
  Run `holo docker configure <service> --set <question>=<answer>` with the
  answer of the user.
- `repository not listed`: the repository of the file is not in the
  preference `template_repos`, or the file came from a local render
  (`holo.local/templates`). holo does not update the file or fetch it from
  GitHub. Tell the user.
- `failed`, `broken`, `invalid tag` or `unknown template`: report it to the
  user.

`--check` compares files from built-in templates with the templates of the
installed holo, and files from community templates with the latest release of
their repository. So when the holo line shows `-> <version>`, `holo update` can still rewrite
a built-in template file shown as `up to date`.

## Update

Update only when the user asks.

1. Run `holo update`. It updates holo first, then each plugin installed with
   `holo plugin add <name> <repo>`, then the managed template files, then
   each older guidance block in `AGENTS.md`. It never adds a block.
2. holo never deploys by itself. For each rewritten file it names the stack.
   Run `holo docker config <stack>`, then `holo docker up <stack>` when the
   user asks.
3. If the stack folders are in a git repository, tell the user that
   `holo update` rewrote tracked files. Commit the rewritten `compose.yml`
   and `AGENTS.md` files with git only when the user asks. Until then, a `git reset --hard`,
   `git checkout` or `git stash` puts the old template versions back.
   The next `holo docker up` then deploys them and recreates those containers.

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
  `--force` replaces every edited file whose template changed.
- When the error names `holo docker configure <service>`, `--force` does not
  help. Run the command that the error shows.
- A file from a community template (and a built-in template with questions,
  such as `caddy`) also records the answers of the user on line 3. An update
  keeps the answers (and migrates pre-answer Caddy files using `http3 = false`).
  A community release can add access, such as a port or a host folder, so show
  the user the change before `holo docker up`.

## Plugins

- If holo reports a replaced plugin, check its repository with `holo plugin ls`
  before retrying the update. The replacement stays in place.
- `holo plugin ls`: installed plugins.
- `holo plugin add <name> <repo>`: install one from a GitHub repository,
  given as owner/name. Only when the user asks.
- `holo plugin rm <name>`: remove one. Only when the user asks.

## Never

- Never edit a managed template file or remove its first line.
- Never run `holo update --force` without the user's agreement.
- Never print a GitHub token. holo reads `GITHUB_TOKEN` or `GH_TOKEN`.

Details: https://l3uddz.github.io/holo/updating.html
