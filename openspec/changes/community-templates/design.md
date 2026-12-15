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
- A template can ask questions, so that the file suits the host.
- Infra stays in holo: its names and the ingress controller role are reserved.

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
reason why it is invalid. `tar`, `flate2` and `toml` become dependencies of
`holo-docker`. It matches paths exactly, after it drops a leading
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
| Newer, and the template is missing, invalid, or fails with the answers | Warn, leave the file |
| Newer, and a question needs an answer | Error, leave the file, also with `--force` |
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
names and the access from the JSON. The folder has two reasons:

- Compose reads `.env` from the project folder, and its errors can quote a line
  of it. The new folder has none, so holo can show the errors of Compose.
  `Cmd::output` drops stderr today, so this read needs its own variant.
- A pipe to stdin can block both sides when the text and the output are larger
  than the pipe's buffer. `Cmd::feed_stdin` is for a short token only.

`tempfile`, today a dev-dependency of `holo-docker`, makes the folder. The
command gets the variables of `holo env`, as every `docker` command does. With
`--no-interpolate`, Compose does not put one in its output: the trial had a set
variable under `environment` and in `secrets`, and the output held only its name.
Compose also did not look for a missing `env_file`.

A trial with Compose v5.8.1 showed that this works with unset required
variables, and how it writes the fields:

- A port is a string or an object, also for the short form.
- With `--no-path-resolution`, every path stays as the file writes it.
- A short volume whose source is a variable gets the type `volume`, with the
  variable as its source.

So a volume is a path on the host when its type is `bind`, or when its source
starts with `$`. It counts as inside the data folder only when its source
starts with `${HOLO_DATA_DIR}/` and has no `..` part.

The output holds only the template's own text, never a resolved variable, so
holo may print values from it. It prints them without control characters.

The list is information, not a permission system. The user chose to trust the
repository, and reviews the file before `holo docker up`.
A template can't hide a port or a mount by leaving it out of its metadata,
because the list comes from the file.

`holo update` does not run this check. It runs no `docker` command today, and
an update must work while Docker is down. The release process of a repository
is the guard there, and the user's git shows the change.

### 7. Infra stays in holo

Three rules keep infra out of the repositories: a repository template with the
name of a built-in one is invalid, `new` refuses the stack `infra`, and a
template whose text contains `holo.ingress.controller` is invalid. The last one
is a search in the text of the template, so it covers every answer, and in the
rendered text, so an answer or a joined text cannot add it. `holo update` and the
list use it too, without Docker.

A user can still put that label on a service of their own, as today.

The search stops a template that takes the role by mistake or by design in the
open. An author could hide the label with a YAML escape. That author could as
well mount the Docker socket, so holo does not look for it.

When a later holo gets a built-in template, such as `traefik`, that name wins
over a repository template. Files that came from the repository keep working,
and `holo update` reports their template as invalid.

### 8. Compose service names

The built-in templates list their helpers in code. For a repository template
they come from the check above. `check_compose_names` in `infra.rs` takes the
list of names that the new service defines. For the existing files from a
repository in the same stack, it runs the same Compose read and adds their
names. It does so only when the stack has such a file. When Compose fails for
one, holo warns and skips it, so a broken service never blocks a new one.

`managed_names` in the same file stays limited to built-in templates. `up` and
`config` use it to skip the convention checks, and must not run this read.

### 9. Questions are data, not code

`template.toml` describes the questions:

```toml
description = "Plex Media Server"

[[questions]]
name = "expose"
ask = "How do you want to reach Plex?"
type = "choice"
choices = [
  { value = "lan", label = "On my LAN" },
  { value = "caddy", label = "Remotely, through Caddy" },
]

[[questions]]
name = "hostname"
ask = "Which hostname?"
type = "text"
default = "[[ name ]].${HOLO_PUBLIC_DOMAIN:?run holo config set public_domain <domain>}"
when = { expose = "caddy" }

[[questions]]
name = "media_read_only"
ask = "Mount your media read-only?"
type = "yes-no"
default = true

[[questions]]
name = "MEDIA_DIR"
ask = "Which folder holds your media?"
type = "variable"
```

`crates/holo-docker/src/questions.rs` owns the rules, the prompts and `--set`.
It gets the input, the output and whether there is a terminal as arguments, so
unit tests need no terminal. It accepts only a template's own names from `--set`,
and no error repeats another argument, because it could be a secret. It has three sources of answers: `--set`, the
stored answers and the defaults. `new`, `configure` and `update` differ only in
which of them they use, and whether they may prompt.

holo refuses a key or a type that it does not know. If it ignored one, a template
for a newer holo would give a wrong file. The other
templates of the repository still work.

Alternative: a script in the template, or an embedded language such as Lua or
Rhai. A script would run on the host when the user creates a service and on each
update, before the user can read the result. Questions can only change the text
of one Compose file, which the user reviews before `up`.

### 10. `variable` questions fill `holo env`

Two kinds of values exist. An answer belongs to one service and can change which
lines the file has. A variable belongs to the host: two Plex services share
`MEDIA_DIR`, and a secret must not be in a file that the user commits. So a
`variable` question stores its value with `holo env`, and the Compose file reads
it as `${MEDIA_DIR:?run holo env set MEDIA_DIR}`.

Alternative: every answer is a variable. Then two services of one template could
not have different answers, and an answer could not add or remove a port.

holo stores all values in one write of `env.toml`, under its lock, after every
check and before it writes the service's file. `holo-config` gets a function that
sets several variables at once. So a refusal leaves no variable behind, and a full
disk leaves no service without its variables. When only the last write fails, the
values stay, which is what the user asked for. `--set` refuses such a question, because a value on the command line is
visible to other processes. No error or debug line holds the value.

### 11. The text of a template

`crates/holo-docker/src/render.rs` uses `minijinja` with `[[ ]]` for values and
`[% %]` for blocks. Its default `{{ }}` would collide with the labels of
caddy-docker-proxy, such as `{{upstreams 32400}}`. A trial with version 2.24
showed:

- Both answers of `expose` gave valid Compose files from one template, and the
  text `{{upstreams 32400}}` and `${MEDIA_DIR}` stayed.
- Its default comment marks `{# #}` removed text such as `{# text #}`, without an
  error. The engine refuses empty marks. holo sets `[%#` and `#%]`, which its own
  check of the tags refuses before the engine sees them.
- It prints a boolean as `True`, so holo sets a formatter that prints `true` and
  `false`.
- The options that remove the line of a block also remove the line end after a
  tag at the end of a line with text, which would join two lines. So a tag must
  stand alone on its line. holo checks that itself, line by line, and at the same
  place refuses every tag except `if`, `elif`, `else`, `endif`, `raw` and
  `endraw`.
- A name without a value is an error only in a branch that runs. So a mistake in
  one branch shows only for that answer. It never gives a wrong file.
- `[[` in a shell test such as `[[ -f /x ]]` is an error, and a nested YAML list
  such as `[["a"]]` changes without one. The page for authors says to put both
  between `raw` tags.

holo builds MiniJinja with `custom_syntax`, `fuel` and `serde` and disables its
default features. MiniJinja's usual environment still adds filters with those
features disabled. holo starts with an empty environment so templates have no
filters, functions or includes. Strict undefined mode reports a missing name
when the template uses it. Fuel limits the engine's work. The docs for authors
name `==`, `!=`, `and`, `or`, `not` and parentheses. holo has no second check of
the conditions. The writer stops at 1 MiB while it renders. holo parses each
template when it reads the archive, so a syntax error makes only that template
invalid.

Alternative: our own replacement code with one form of `if`. It saves one small
dependency, but `and`, `or` and `elif` would come next, with our own errors and
docs. The syntax of Jinja is known from Ansible and Home Assistant.

A template for a repository uses `[[ name ]]`. The built-in ones keep `__NAME__`,
so their text and version do not change.

### 12. The answers are in the file

The file starts with three lines: the header, a comment that holo manages the
file, and `# holo-answers: {"image":"plexpass","expose":"lan"}`.

`holo update` and `configure` read them from there. One file means one atomic
write, and the answers move with the service folder and its git history. They are
part of the text that the checksum covers. So a changed answers line counts as an
edit, as for any other line. The line is always there, also as `{}`, so a missing
one means an edit. A new question changes the text even when the
Compose part stays the same.

Alternative: a second file beside `compose.yml`. A failure between two writes
could then leave answers that do not match the file.

An update never guesses. It uses a default only for a new question. When a stored answer is no longer valid, such as a choice that is
gone, it stops for that file, because the default could be another image or a
published port. It also stops when a question is gone while another is new: that
can be a renamed question, and its default could undo the user's choice.

`configure` renders the latest release, because holo keeps no old one. So it also
updates the file, and says so. It uses the checks and the safe rewrite of
`holo update`, plus the Compose check, because new answers can add a helper
service. `check_compose_names` then leaves out the service itself, or its own
helpers would count as taken. It compares the new text with the file on disk, not
with the checksum, so `--force` also restores an edited file with the same answers.

### 13. A check for authors

An author cannot run Compose on a file with `[[ ]]` and `[% %]`. An update also
goes to hosts without a Compose check. So the release process of a repository
needs a test, and `holo docker templates check <folder>` is that test. It takes a
folder, never the current one, as other holo commands do.

It uses the reader of `repos.rs` on files from a folder in place of an archive,
the code of `questions.rs` and `render.rs`, and `template_check.rs` for each
different result. It sends no request. `docker compose config` needs no daemon, so
it runs in a normal CI job.

Every combination is the simple rule that finds a mistake in any branch. Equal
results run through Compose once. 256 combinations are eight yes-no questions,
which is more than a template should ask. A warning says when some are left out.
A `text` question has no list of answers, so it needs a default or an `example`,
such as a port. The user sees the example as a hint.

### 14. Conventions and other features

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
- [An update adds a helper service whose name the stack already uses] → The check
  of names needs Compose, so it runs only for `new` and `configure`. Compose
  would merge both definitions without an error. The page for authors says to
  add a helper only in a major release, and the user's git shows it.
- [An answer is wrong for YAML] → The author puts a text answer between double
  quotes, and holo refuses `"` and `\` in it. Compose checks the new file.
- [A user puts a secret in a text answer] → It would be in the file. Authors use
  a `variable` question for a secret. The docs say so.

## Migration Plan

Nothing to migrate: files from built-in templates keep their header, and the
new preference has a default. To roll back, run `holo config unset
template_repos` first, because an older holo refuses a config file with an
unknown key. Then install the previous holo. Services from a repository keep
deploying, and that holo reports their header as malformed in `holo update`.
