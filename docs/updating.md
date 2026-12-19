# Updating holo

This page helps you update holo, the plugins that you installed with
`holo plugin add`, the managed template files of your services, and holo's
guidance for coding agents. For
other terms, see [Words holo uses](README.md#words-holo-uses).

## Update everything

```sh
holo update           # install the latest release of holo and of each plugin,
                      # then update the managed template files
holo update --check   # only show what is installed and what an update changes
holo update --force   # also rewrite template files that were edited by hand
```

`holo update` updates holo first. Then it updates each plugin that you
installed with `holo plugin add`, in name order. Then it updates the
[managed template files](services.md#managed-template-files), and last
the [guidance for coding agents](#guidance-for-coding-agents).

If you have no managed plugins, both `holo update` and `holo update --check`
show `· no plugins are installed` on stderr before the template step.

Install holo into a folder that your user can write to, such as
`~/.local/bin`, so that `holo update` can replace it.

## See what an update changes: `--check`

`holo update --check` changes nothing. Its table on stdout has one row for
holo, one for each plugin, one for each managed template file, and one for
each `AGENTS.md` with holo's guidance block. stderr
shows only warnings, errors and `· no plugins are installed`, so each status
appears once.

```text
holo             0.1.0        up to date
infra/dockflare  dockflare 0  -> 1
```

The line of a template file shows `<stack>/<name>`, the template and its
version, and then one of these:

- `-> <version>`: `holo update` rewrites the file to that version.
- `up to date`: the file is at the current version. holo does not rewrite
  it, edited or not.
- `edited`: the file is at an older version, and somebody edited it by
  hand. `holo update` leaves it alone. See
  [If something goes wrong](#if-something-goes-wrong).
- `unknown template`: this holo does not know the template that the file
  names, or the newer release of the repository has no valid template of that
  name.
- `needs answers`: the new release needs an answer from you. Run
  `holo docker configure <stack>/<name>`.
- `repository not listed`: the repository of the file is not in
  `template_repos`, or the file was rendered locally with
  `holo docker templates render` (`holo.local/templates`, which holo never
  fetches from GitHub).
- `invalid tag <tag>`: the latest release of the repository has a tag that is
  not `vMAJOR.MINOR.PATCH`.
- `failed`: the check of the file failed. A stack that holo cannot scan
  shows as `<stack>  failed`.

The line of a guidance block shows the path of its `AGENTS.md`,
`guidance` and the version of the block, and then `-> <version>` or
`up to date`, or only `failed`.

`--check` exits with 1 for a `failed` line. It also exits with 1 when holo
cannot read its own latest release; then it prints the error and no table.
It does not take `--force`.
It compares the files from built-in templates with the templates of the holo
that runs it. So after an update of holo, `holo update` can still rewrite files that `--check`
showed as `up to date`. For a file from a community template, it reads the
latest release of the repository.

## How holo installs a release

A release is newer when its tag, `vMAJOR.MINOR.PATCH`, is greater than the
installed version. holo skips any other tag with a warning, and it never
installs an older version. For each newer release, holo does three things:

1. It downloads and checks `SHA256SUMS` first, then downloads the archive
   and compares the checksum.
2. It takes only the binary out of the archive.
3. It renames the new binary over the old one, so that a binary is never
   half written.

If one plugin fails, holo logs an error for it, continues with the others,
and exits with 1.

The new binary finishes the update. After holo replaces itself, it runs the
new binary in its place, with the same arguments. So the new holo, with its
newer templates, updates the plugins and templates.

- The new holo sends no second request for its own release.
- It stops with an error if its version is not the one that holo installed.
- If the new binary cannot start, holo says so. Then run `holo update`
  again.
- `--check` installs nothing, so it never hands off.

Backups, restores, updates, and commands that add or remove plugins share
the `backup.lock` file next to the configuration file. If another command
holds the lock, an update exits before it installs anything. The new
binary takes the lock again before it reads the plugin list.
`holo update --check` can still run while the lock is held.

## Template files

For each registered stack, `holo update` looks at every service whose
`compose.yml` is a managed template file. If the file uses an older
template version, holo rewrites it from the current template using the
service name in its first line. It then tells you to run
`holo docker up <stack>`.

holo never deploys by itself. It never changes `compose.local.yml`,
`.disabled`, or a file without the `# holo-template:` first line.

The rewrite writes the new file in the service folder that holo checked. It
keeps the owner, group, mode, and access ACL (access control list) of the
old file. If the file changes while holo replaces it, holo restores the
changed version and fails. Some filesystems, such as some network
filesystems, cannot swap two files in one step. There, a program that saves
the file at that moment can still lose its save.

holo never rewrites a file at the current version, edited or not.

### Files from community templates

For a file from a [community template](templates.md), holo reads the latest
release of the repository that the first line names. The repository must be in
`template_repos`. holo fills in the new template with the answers in your
file. If the text and the list of answers did not change, the file stays as it is,
also its version.

holo asks nothing during an update, and it never guesses:

- If the template has a new question with a default, holo uses the default and
  tells you. To change it, run `holo docker configure <stack>/<name>`.
- If holo rewrites the file and a variable that the template asks for has no
  value, holo tells you to run `holo env set <name>`.
- If any other new question has no default, your choice is gone, or a question was
  replaced by another one, holo leaves the file alone and fails for it, also
  with `--force`. Run `holo docker configure <stack>/<name>`.

An update can add access, such as a port or a mount. Read the change before
you run `holo docker up`.

### After an update

If you keep your stacks in a git repository, commit the files that
`holo update` rewrote. holo does not commit them. Until you do, a
`git reset --hard` or `git checkout` of those files puts the old template
versions back, and the next `holo docker up` deploys them and recreates
those containers.

For what changed in each template version, see
[Upgrade notes](upgrade-notes.md#template-versions).

## Guidance for coding agents

`holo agent init` writes a block of holo's guidance into `AGENTS.md` of
your stacks repository. See [Coding agents](agents.md). When the block in
a file is older than the guidance of this holo, `holo update` replaces the
block, keeps the rest of the file, and tells you to commit the change. It
never adds a block to a file that has none, and never changes `CLAUDE.md`
or `GEMINI.md`.

If the block in `AGENTS.md` has a start line without an end line, or there
are two blocks, holo leaves the file alone, fails for it and exits with 1.
Fix or remove the block. holo also fails for an older block in an
`AGENTS.md` that is a link, because it never writes through a link.

## The GitHub token

holo talks to the GitHub API itself, over HTTPS with the CA certificates of
the system. It sends a GitHub token when it finds one, in this order:

1. `GITHUB_TOKEN` in its environment.
2. `GH_TOKEN` in its environment.
3. `GITHUB_TOKEN` stored with `holo env set GITHUB_TOKEN`.

A private repository needs a token. A public one works without a token, but
a token still helps. GitHub allows 60 API requests an hour from one IP
address without a token, and 5,000 with one. When holo reaches the limit, it
stops and says when to try again.

The best token is a fine-grained one that can only read the contents of the
repositories that holo installs from. Give it for one run, as in
`GITHUB_TOKEN=<token> holo update`. Type it, or read it from a file that
only you can read. On a host signed in to the GitHub CLI, this works too.
That CLI token carries every scope that you gave the CLI:

```sh
GITHUB_TOKEN="$(gh auth token)" holo update
```

A token that you store with `holo env`, or export for your whole shell, also
reaches `docker compose` and plugins, as every key setting does. holo sends
the token only to `https://api.github.com`. When GitHub redirects a download
to another origin, holo drops the token and API version header and never
re-attaches them on any later redirect. holo never logs the token or a
download URL.

## If something goes wrong

- If another program replaces a plugin folder after holo lists the
  installed plugins, holo leaves the replacement alone and reports the
  plugin name. Check the repository with `holo plugin ls` before you run
  `holo update` again.
- If an error says that a template file was edited by hand at an older
  version, holo left it alone. Copy the changes that you want to keep
  to `compose.local.yml` next to it. Then run `holo update --force`.
  `--force` replaces every edited file whose template changed, so save the
  changes of each file first. If the error names `holo docker configure`, run
  that command, because `--force` does not help there.
- If a file is broken, holo reports an error, even with `--force`. A file is
  broken when its first line is malformed, when it is behind a link, or when
  `compose.yml` is not a regular file.
- If holo cannot scan a stack, such as one with a service folder that holo
  cannot enter, holo reports an error for that stack. A registered stack
  whose folder is missing gives a warning only.
- If holo cannot read a repository of community templates, it reports one
  error and fails for each file from it.
- In each of these cases, holo continues with the other services and stacks.
  At the end, it exits with 1.
- If holo warns about the repository of a file, holo left the file alone, and
  the service keeps running. Add the repository to `template_repos` again, or
  tell its owner what the warning says. The
  warning does not change the exit code.
- If holo stops because of the GitHub rate limit, wait until the time that
  holo names, or give a token. See [The GitHub token](#the-github-token).
- If the update exits because another command holds the backup lock, run
  `holo update` again when that command finishes.
