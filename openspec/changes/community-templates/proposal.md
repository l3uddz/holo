# Proposal

## Why

holo has built-in templates for three host-wide services: `dockflare`,
`caddy` and `autoheal`. Users also want ready-made templates for apps such as
Plex, which need more than `holo docker new --image` gives: a healthcheck that
suits the app, a setup port on the host only, backup exclusions. Hosts also
differ: one publishes Plex on its LAN, another serves it through Caddy.

Such templates don't belong in holo. Each one would tie an app's upkeep to a
holo release. holo should give users the means to use templates, and the
community should provide them. The README roadmap already names community
templates.

There is no GitHub issue for this change.

## What Changes

- **New preference `template_repos`** (`HOLO_TEMPLATE_REPOS`): an ordered,
  comma-separated list of GitHub repositories that hold templates. Its default
  is the community repository, `l3uddz/holo-templates`. A user who trusts
  another repository adds it to the list.
- **`holo docker new <stack>/<name> --template <template>`** also takes a
  template from these repositories. The built-in names always come first. Then
  the first repository in the list that has the template provides it.
  `--template <owner>/<repo>/<template>` picks one repository of the list.
- **Questions.** A template can ask the user a few things, such as which image
  to use, whether to publish ports on the LAN or use Caddy, and which hostname.
  The answers choose values and blocks of lines in the Compose file. A question
  can also ask for a variable of the whole host, such as `MEDIA_DIR`, when it is
  not set yet, and stores it with `holo env`. A template runs no code on the
  host.
- **`--set <question>=<answer>`** answers a question on the command line. Without
  a terminal, holo uses the defaults, and fails when a question has none.
- **New command `holo docker configure [<stack>/]<name>`** asks the questions
  again, with the current answers as defaults, and rewrites the file.
- holo reads the new file with Docker Compose before it writes it, and shows
  the access that it asks for, such as published ports, devices, the Docker
  socket and folders outside `data_dir`. This is information for the user, not
  a permission system: the list of repositories is the only trust decision.
- **New command `holo docker templates [--json]`** lists every template that
  `--template` accepts.
- **New command `holo docker templates check <folder>`** lets an author, or the
  CI of a repository, test templates before a release. It fills in each template
  with every combination of answers and checks the results with Compose.
- A file from a repository is a managed template file. Its first line records
  the repository and the release that it came from. The user's changes go in
  `compose.local.yml`, as for a built-in template.
- **`holo update`** rewrites such a file when a newer release of its
  repository changes the template's text. It keeps the user's answers, and asks
  nothing. It never rewrites an edited file without `--force`, and never reads a
  repository that is not in the list.
- **`holo update --check`** downloads the template archive of a repository
  when a newer release exists, because it must compare the text. It still
  downloads no archive of holo or a plugin.

Existing stacks deploy the same way. Files from the built-in templates and
their first lines stay as they are. No generated file changes. No migration
note is needed.

`--template` takes free text instead of a fixed set of values, so shell
completions and the form in `holo tui` no longer offer the three built-in
names. An unknown name fails with exit code 1 instead of the usage error 2.

### Non-goals

- The content of the community repository, including the Plex template. That
  repository is separate work. It must have a first release before a holo
  release includes this change.
- An option to serve plain HTTP beside HTTPS on a direct route. That is a
  separate change.
- Templates with more than one file. A template is one Compose file.
- Templates from a Git host other than GitHub, a branch, or a local folder.
- Infra templates from a repository. holo manages infra. The names of the
  built-in templates are reserved, a repository template cannot go to the stack
  `infra`, and one that sets `holo.ingress.controller` is invalid. A new
  controller, such as Traefik, would be a built-in template.
- A scripting language, loops, or hooks in a template.
- Questions in the built-in templates.
- Signatures. The checksum detects a damaged download. It does not protect
  against a repository owner who publishes a harmful template.
- A cache of downloaded templates.

## Capabilities

### New Capabilities

- `community-templates`: the list of template repositories, their release
  format, how holo finds a template, the questions that it asks, what it checks
  and shows, `holo docker configure`, the list of templates, and the check for
  authors.

### Modified Capabilities

- `service-management`: `--template` also takes a template from a repository,
  a managed file can record a repository, and `configure` takes a service address.
- `updates`: `holo update` also rewrites template files that came from a
  repository, with the stored answers, and `--check` may download a template archive.
- `stack-deployment`: the convention checks of `up` and `config` also cover
  services from a repository template, and `configure` warns in another checkout.
- `host-preferences`: the key `template_repos`, its default and its variable.
- `cli`: `holo docker templates` has `--json` and can log several errors.
- `terminal-ui`: the output pane runs `holo docker templates`. `docker new` with
  a template, and `docker configure`, run in the terminal. The forms leave out
  `--set`.

## Impact

- New crate `crates/holo-release`: the GitHub client and the release code that
  now live in `holo-update`. `holo-docker` needs them too, and `holo-update`
  already depends on `holo-docker`, so they can't stay there.
- `crates/holo-docker`: four new modules, for the repositories, the questions,
  the text of a template and the check with Compose, plus changes in `scaffold.rs`, `managed.rs`,
  `infra.rs`, `upgrade.rs`, `networks.rs`, `deploy.rs`, `overview.rs` and
  `lib.rs`.
- `crates/holo-config`: the new key and the check of a repository name, which
  `holo plugin add` then shares.
- `crates/holo-update` and `crates/holo-tui`: template versions become text.
- New dependency: `minijinja`, a template engine without access to files or the
  network. `holo-docker` also starts to use `tar`, `flate2`, `toml` and
  `tempfile`, which the workspace already has.
- `holo docker new` with a repository template and `holo docker templates`
  need the network. `holo docker new` with a repository template needs Docker
  Compose. With `--image` or a built-in template, it uses Compose only when the
  stack already has a service from a repository, and goes on without it.
- Docs: `docs/services.md`, `docs/updating.md`, `docs/configuration.md`,
  `docs/README.md`, `docs/SUMMARY.md`, the README roadmap, the agent topics and `AGENTS.md`. A
  new page, `docs/templates.md`, says how to use and publish templates.
