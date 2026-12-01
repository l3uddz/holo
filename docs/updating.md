# Updating holo

## Updating: `holo update`

```sh
holo update           # install the latest release of holo and of each plugin,
                      # then update the managed template files
holo update --check   # only show what is installed and what would change
holo update --force   # also rewrite template files that were edited by hand
```

`holo update` checks holo first, then each plugin installed with `holo plugin add`, in name order, then the [managed template files](services.md#managed-template-files). For each newer release, it does three things:

1. It downloads the archive and `SHA256SUMS`, and checks the checksum.
2. It takes only the binary out of the archive.
3. It renames the new binary over the old one, so a binary is never half written.

A release is newer when its tag, `vMAJOR.MINOR.PATCH`, is greater than the installed version. holo skips any other tag with a warning, and it never downgrades. When one plugin fails, holo logs an error for it, continues with the others, and exits with 1.

**The new binary finishes the update.** After holo replaces itself, it runs the new binary in its place, with the same arguments, so the plugins and templates are updated by the new holo and its newer templates. The new holo sends no second request for its own release. It stops with an error if its version is not the one that was installed. If the new binary can't start, holo says so: run `holo update` again. `--check` installs nothing, so it never hands off.

Backups, restores and updates share a lock. If the lock is held, an update
exits before it installs anything. `holo update --check` can still run.

**Templates.** For each registered stack, `holo update` looks at every service whose `compose.yml` is a managed template file. When the file is at an older template version, holo rewrites it with the current template, for the service name in its header. Then it says to run `holo docker up <stack>`. holo never deploys by itself, and never changes `compose.local.yml`, `.disabled` or a file without a header.

- **A file edited by hand** at an older version is left alone, with an error. Copy the changes you want to keep to `compose.local.yml` next to it, then run `holo update --force`. `--force` replaces every edited template file, so save the changes of each first. A file at the current version is never rewritten, edited or not.
- **The rewrite** writes the new file in the service directory that holo checked, and keeps the old file's owner, group, mode and access ACL. If the file changes while holo replaces it, holo puts the changed version back and fails. Where the filesystem can't swap two files in one step, as on some network filesystems, a program that saves the file at that moment can still lose its save.
- **A broken file** is an error, even with `--force`: a malformed header, a managed file behind a link, or a `compose.yml` that is not a regular file.
- **A stack holo can't scan**, such as one with a service directory that holo may not enter, is an error for that stack. A registered stack whose directory is missing gives a warning only.
- holo continues with the other services and stacks, and exits with 1 when any of these errors happened.

**`--check`** prints one line for holo, one for each plugin, and one for each managed template file, and changes nothing. A template file's line is `<stack>/<name>`, the template and its version, and then `-> <version>`, `up to date`, `edited` or `unknown template`. A file that failed its check shows `failed`, and so does a stack that holo couldn't scan, as `<stack>  failed`. `--check` exits with 1 only for a `failed` line, and doesn't take `--force`. It compares the files with the templates of the holo that runs it, so after an update of holo, `holo update` may still rewrite files that `--check` showed as `up to date`.

```text
holo             0.1.0        up to date
infra/dockflare  dockflare 0  -> 1
```

**Token.** holo talks to the GitHub API itself, over HTTPS with the system's CA certificates. It sends a GitHub token when it finds one, in this order:

1. `GITHUB_TOKEN` in its environment;
2. `GH_TOKEN` in its environment;
3. `GITHUB_TOKEN` stored with `holo env set GITHUB_TOKEN`.

A private repository needs a token. A public one works without, but a token is still recommended: GitHub allows 60 API requests an hour from one IP address without a token, and 5,000 with one. When the limit is reached, holo stops and says when to try again.

The best token is a fine-grained one that can only read the contents of the repositories that holo installs from. Pass it for one run, as in `GITHUB_TOKEN=<token> holo update`, typed or read from a file only you can read. On a host where the GitHub CLI is signed in, this also works, but the CLI's token has every scope the CLI was granted:

```sh
GITHUB_TOKEN="$(gh auth token)" holo update
```

A token stored with `holo env`, or exported for your whole shell, also reaches `docker compose` and plugins, as every stored variable does. holo's own requests send the token only to `https://api.github.com`. When GitHub redirects a download to its asset storage, holo drops the token. holo never logs the token or a download URL.
