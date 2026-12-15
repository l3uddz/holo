# Design

## Context

`holo docker new --template` takes one of three built-in templates, a Rust
enum in `scaffold.rs`. Its file starts with a header that records the
template, an integer version, the service name and a checksum (`managed.rs`).
`holo update` renders the template again and rewrites a file that is older
and not edited (`upgrade.rs`).

`holo-update` has a GitHub client for releases: it reads the latest release,
downloads assets, follows redirects without leaking the token, and checks
`SHA256SUMS`. `holo-update` depends on `holo-docker`.

`holo-docker` has no YAML parser. It reads Compose files by running
`docker compose config --format json`.

The maintainer decided:

- Only core infra templates stay built in. Apps come from the community.
- The community repository is the first entry of a list. Users add only
  repositories that they trust.
- `holo update` updates files from repositories too.

## Goals / Non-Goals

**Goals:**

- A user gets a working service from a community template with one command,
  and overrides it in `compose.local.yml`.
- A contributor needs to know Compose and nothing about holo's source.
- One mechanism for trust: the list of repositories.

**Non-Goals:** see the proposal.

## Decisions

### 1. The list is a preference, not a new command group

`template_repos` is a normal `holo config` key with a comma-separated value.
`Key::validate` in `crates/holo-config/src/key.rs` checks it. `Config` gets
`template_repos()`, which splits the value. The check of `owner/name` moves
from `plugins.rs` in `holo-update` to `holo-config`, and both use it.

Alternative: `holo template repo add|ls|rm` with a TOML array. It needs a
command group, file format and tests for something users do rarely. It can
come later without a change to the stored header.

`set` replaces the whole list. When `--template owner/repo/name` names a
repository that is not listed, the error prints the full command with the
current list plus the new one, so the user doesn't have to compose it.

### 2. First match wins, and a failure stops the search

The order of the list is the user's order of trust. A later repository can't
hide a template of an earlier one. If holo skipped an unreachable repository,
an outage could change where `plex` comes from. So it stops instead.

Alternative: refuse a name that two repositories have. holo would then have
to read every repository for each `new`, and a new template in one repository
would break a command that worked before.

### 3. New crate `holo-release`

`holo-docker` needs the GitHub client, and `holo-update` depends on
`holo-docker`, so the client can't stay in `holo-update`. A new crate,
`crates/holo-release`, takes `github.rs` unchanged, and from `release.rs` the
version, the release and asset types, the checksum check and the size-limited
reader. That reader gets its limit as a field, because its error names a fixed
256 MiB today. The binary-specific parts (`check_target`, `archive_name`,
`extract`) stay in `holo-update`. `holo update` keeps its platform check, so
only `holo docker` works with templates on other platforms.

The crate depends on `holo-config` (for the stored token) and `holo-http`.
The client keeps following the API redirect that GitHub gives for a renamed
repository, as it does for plugins. `HOLO_GITHUB_API` keeps working in debug
builds only.

Alternative: a trait that `holo-docker` defines and `holo-update` implements.
`holo docker new` runs without `holo-update`, so the binary would have to pass
the client through. A shared crate is simpler.

### 4. One release archive for each repository

The release of a template repository has `holo-templates.tar.gz` and
`SHA256SUMS`. The names carry no version, as for holo and plugins.

```text
plex/
  compose.yml
  template.toml     description = "Plex Media Server"
```

`crates/holo-docker/src/repos.rs` owns this: it downloads the archive of a
repository, reads the entries in memory, and keeps each template or the
reason why it is invalid. It matches paths exactly, after it drops a leading
`./`. Two entries with the same path make that template invalid. Limits:
5 MiB for the archive and 32 MiB inflated, which fail the repository, and
256 KiB for each file, which makes only that template invalid. The rendered
file with its header must fit `FILE_LIMIT` of `holo-sys` (1 MiB), or a later
`holo update` could not read it. Both `new` and `update` check that.

A `Repos` value lives for one command and holds the result for each
repository, so a command reads each one at most once. It compares names without
regard to ASCII case, and uses the spelling of `template_repos`. It keeps
errors too. A rate limit sets a flag that stops all later requests.

Alternative: the source archive that GitHub makes for a tag. It has no
checksum file, and GitHub does not promise stable bytes.

### 5. The release is the version, and the text decides

A built-in template has a hand-raised integer version, and a pinned hash in a
test reminds the developer. A community contributor would forget it. So a
file from a repository records the release that it came from:

```text
# holo-template: repo=<owner>/<repo> template=<t> version=1.4.0 service=<s> sha256=<hex>
```

`holo update` then decides, for a file with header release R and checksum H:

| State | Result |
| --- | --- |
| The repository is not in the list | Warn, leave the file |
| The latest release is R or older | Up to date, no download |
| Newer, and the template is missing or invalid | Warn, leave the file |
| Newer, and the rendered text has the checksum H | Up to date |
| Newer, the text differs, the file is not edited | Rewrite at the new release |
| Newer, the text differs, the file is edited | Error, or rewrite with `--force` |

H is the checksum of the text that holo wrote, so it answers "did the template
change" also for an edited file. When the text is the same, the header keeps R.
Each later update downloads the small archive again until the text changes.
That is better than touching every file, and every user's git history, on each
release of the repository.

`Header` in `managed.rs` gets an `origin`: built-in with a `u32` version, or a
repository with a release. Every place that asks "which built-in template is
this" (`infra.rs`, `networks.rs`, `deploy.rs`, `overview.rs`) goes through one
function that returns nothing for a repository. So a repository template
called `caddy` never counts as the built-in one.

An older holo reports such a file as malformed in `holo update`, and still
deploys it.

### 6. Check and report with Compose

`crates/holo-docker/src/template_check.rs` runs

```sh
docker compose --project-name holo --project-directory <tmp> -f <tmp>/compose.yml \
  config --no-interpolate --no-path-resolution --format json
```

on a copy of the text, alone in a new temporary folder, and reads the service
names, the labels and the access from the JSON. The folder has two reasons:

- Compose reads `.env` from the project folder, and its errors can quote a line
  of it. The new folder has none, so holo can show the errors of Compose.
  `Cmd::output` drops stderr today, so this read needs its own variant.
- A pipe to stdin can block both sides when the text and the output are larger
  than the pipe's buffer. `Cmd::feed_stdin` is for a short token only.

A trial with Compose v5.8.1 showed that this works with unset required
variables, and how it writes the fields:

- A port is a string or an object, also for the short form.
- `labels` stays a list when the file has a list. Both forms count.
- With `--no-path-resolution`, every path stays as the file writes it.
- A short volume whose source is a variable gets the type `volume`, with the
  variable as its source.

So a volume is a path on the host when its type is `bind`, or when its source
starts with `$`. It counts as inside the data folder only when its source
starts with `${HOLO_DATA_DIR}/` and has no `..` part.

The output holds only the template's own text, never a resolved variable, so
holo may print values from it. It prints them without control characters.

The list is information, not a permission system. The user chose to trust the
repository, and reviews the file before `holo docker up`. For the same reason,
holo lists the label `holo.ingress.controller` and does not refuse it. Any
Compose file can use that label today, for example to adopt a cloudflared that
the user set up, and a check at creation only would not cover an update.
A template can't hide a port or a mount by leaving it out of its metadata,
because the list comes from the file.

`holo update` does not run this check. It runs no `docker` command today, and
an update must work while Docker is down. The release process of a repository
is the guard there, and the user's git shows the change.

### 7. Compose service names

The built-in templates list their helpers in code. For a repository template
they come from the check above. `check_compose_names` in `infra.rs` takes the
list of names that the new service defines. For the existing files from a
repository in the same stack, it runs the same Compose read and adds their
names. It does so only when the stack has such a file. When Compose fails for
one, holo warns and skips it, so a broken service never blocks a new one.

`managed_names` in the same file stays limited to built-in templates. `up` and
`config` use it to skip the convention checks, and must not run this read.

### 8. Conventions and other features

`up` and `config` skip the convention checks for built-in templates, because
holo writes them. They run for a repository template. An author who needs an
exception, such as an image that starts as root, sets `holo.check.user:
"false"` in the template. That is visible in the file.

The services table in `holo tui` shows `<template> v<version>` for both
kinds. The overview sends no request, so it shows no available update for a
file from a repository.

## Risks / Trade-offs

- [A repository owner publishes a harmful template, or loses the account] →
  Only listed repositories count. Nothing runs until the user runs
  `holo docker up`. The docs say that a template can take over the host.
- [An update adds access, such as the Docker socket] → `holo update` names
  each rewritten file and says to run `up`. The docs tell the user to read the
  change first, for example with `git diff`.
- [The default repository does not exist yet] → The holo release with this
  change waits for the first release of the repository. Until then, an unknown
  template name fails with a 404 error that names the repository.
- [The anonymous GitHub limit is 60 requests an hour] → One command reads each
  repository once. A lookup takes one request for the release and two for its
  assets. A token from `holo env` raises the limit.
- [Compose changes how it prints uninterpolated files] → Only the access list
  depends on those details. The unit tests pin both forms. The real-Docker
  workflow runs one template through the current Compose.
- [The TUI form and completions lose the three names] → `holo docker
  templates` lists them, and the error for an unknown name points to it.

## Migration Plan

Nothing to migrate: files from built-in templates keep their header, and the
new preference has a default. To roll back, run `holo config unset
template_repos` first, because an older holo refuses a config file with an
unknown key. Then install the previous holo. Services from a repository keep
deploying, and that holo reports their header as malformed in `holo update`.
