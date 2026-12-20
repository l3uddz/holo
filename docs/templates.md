# Community templates

This page helps you create a service from a community template, change its
answers later, and publish templates of your own. For other terms, see
[Words holo uses](README.md#words-holo-uses).

A community template is a ready Compose file for one app, such as a media
server, in a GitHub repository. It can ask questions, so that the file suits
your host. Among the [built-in templates](services.md#use-a-built-in-template),
`dockflare` and `autoheal` ask nothing, while `caddy` asks one yes-no question
(`http3`, off by default) and works with `--set` and `holo docker configure`
without network access.

## Find a template: `holo docker templates`

```sh
holo docker templates          # list the templates
holo docker templates --json   # the same, with the questions of each template
```

The list on stdout has one line for each template: the name to give to
`--template`, where it comes from, and what it is. This is an example:

```text
dockflare                built-in                 Manage Cloudflare tunnel routes
plex                     l3uddz/holo-templates    Plex Media Server
example/templates/plex   example/templates        Plex with my defaults
```

holo reads the repositories in the preference `template_repos`. By default,
that is `l3uddz/holo-templates`, the community repository. If two
repositories have a template with the same name, the first one in the list
wins. To use the other one, give its full name,
`<owner>/<repo>/<template>`.

## Create a service from a template

```sh
holo docker new media/plex --template plex
```

holo downloads the latest release of the repository, checks it, and asks the
questions of the template:

```text
How do you want to reach the app?
  1. lan (On my LAN)
  2. caddy (From the internet, through Caddy)
> 1
Which port of the host?
(for example 8080) > 8080
Mount your documents read-only?
[Y/n] >
```

- Press Enter to take the default in the square brackets.
- For a choice, type its number or its name.
- To stop, press Ctrl-C or Ctrl-D. holo then creates and stores nothing.

holo then writes `plex/compose.yml`. It also lists the access that the file
asks for, such as published ports, folders outside `data_dir`, file-backed
`secrets` or `configs`, `volumes_from`, host or `container:` namespaces, or
the Docker socket. holo starts nothing. So do this next:

1. Read `plex/compose.yml`. The comments at its top hold the next steps.
2. Run `holo docker up media`.

You can create more than one service from a template. Give each one its own
name, such as `media/plex-kids`.

A community template cannot go to the [infra stack](stacks.md#the-infra-stack),
because that stack is for services that serve the whole host.

### Questions about a variable

Some questions ask for a value that the whole host shares, such as the folder
of your media, or for a secret. holo stores that answer as `holo env set`
does, and the Compose file reads it as `${NAME}`. So the value is never in
`compose.yml`. If the variable already has a value, holo does not ask.

If you press Enter without a value, holo creates the service and tells you to
run `holo env set <name>` later. See [Configuration](configuration.md).

### Answer without a prompt: `--set`

Give `--set <question>=<answer>` once for each question that you want to
answer on the command line:

```sh
holo docker new media/plex --template plex --set expose=lan --set gpu=yes
```

`holo docker templates --json` shows the names of the questions and their
choices. A yes-no question takes `yes`, `no`, `true` or `false`. `--set`
refuses a variable, because other users of the host can see a command line.
Use `holo env set <name>` for it.

In a script, where there is no terminal, holo takes the default of each other
question and logs it. If a question has no default, holo fails and names each
`--set` that is missing. A variable without a value is no failure: holo
creates the service and tells you to run `holo env set <name>`.

## Change the answers: `holo docker configure`

```sh
holo docker configure media/plex
holo docker configure media/plex --set expose=caddy
```

holo asks the questions again, and your current answers are the defaults. It
then writes `compose.yml` again from the latest release of the template. So
this command also updates the file. Read the file, and run
`holo docker up media` to apply it.

The answers are in the third line of `compose.yml`, after `# holo-answers:`.
Do not edit that line. Use `holo docker configure`.

## Change something that the template does not ask

The `compose.yml` is a [managed template file](services.md#managed-template-files).
Do not edit it. Put your changes in `compose.local.yml` next to it. See
[Local overrides](services.md#local-overrides).

## Update the files

`holo update` also updates the files from community templates, with your
answers. It rewrites a file only when the result or the list of answers
changed, and never starts a container.

Read the change before you deploy it, because a new release can ask for more
access. If your stacks are in a git repository, use `git diff`. Then run
`holo docker up <stack>`. For the details, see
[Updating holo](updating.md#files-from-community-templates).

## Add a repository

`holo config set template_repos` replaces the whole list. Name the
repositories that you keep and the new one, with commas and no spaces:

```sh
holo config set template_repos l3uddz/holo-templates,example/templates
```

**Add only a repository that you trust.** A template can ask Docker for
anything, such as the Docker socket or the root folder of the host. With that
access, a service controls the host. holo checks that a file is valid and
lists the access, but it does not block any. The owner of the repository can
also change a template later, and `holo update` then writes the change into
your files.

If you remove a repository from the list, its services keep running, but
`holo update` does not update their files any more.

## Write a template

A template is a folder with two files. The name of the folder is the name of
the template: 1 to 32 lowercase letters, digits and `-`, with no `-` at the
start.

```text
notes/
  template.toml
  compose.yml
```

### The questions: `template.toml`

```toml
description = "Notes app with a web page"

[[questions]]
name = "expose"
ask = "How do you want to reach the app?"
type = "choice"
choices = [
  { value = "lan", label = "On my LAN" },
  { value = "caddy", label = "From the internet, through Caddy" },
]

[[questions]]
name = "port"
ask = "Which port of the host?"
type = "text"
example = "8080"
when = { expose = "lan" }

[[questions]]
name = "read_only"
ask = "Mount your documents read-only?"
type = "yes-no"
default = true

[[questions]]
name = "DOCUMENTS_DIR"
ask = "Which folder holds your documents?"
type = "variable"
```

`description` is the only key that every template needs. A template can have
up to 20 questions. Each question has a `name`, the text `ask` and a `type`:

| Type | The answer | Its own keys |
| --- | --- | --- |
| `text` | One line of text | `example`, which you must give when there is no `default` |
| `choice` | One of the `choices` | `choices`: 2 to 20 entries with a `value` and, if you want, a `label` |
| `yes-no` | Yes or no | |
| `variable` | A value that holo stores with `holo env` | `secret = true` hides what the user types |

- The `name` of a question has 1 to 32 lowercase letters, digits and `_`, and
  starts with a letter. It cannot be `name` or a word of the template syntax,
  such as `if`, `set` or `filter`. The name of a `variable` question follows the
  [rules of `holo env`](configuration.md#names) instead.
- `default` is the answer that the user gets with Enter. A `variable` cannot
  have one. In the default of a `text` question, `[[ name ]]` is the service
  name. Leave `default` out when you cannot know the right answer.
- `when` names earlier `choice` or `yes-no` questions and the answer that
  each must have. If one has another answer, holo does not ask the question.
- A secret, such as a token, must be a `variable` question with
  `secret = true`. holo writes every other answer into the file, which users
  can commit to git.

### The Compose file: `compose.yml`

```yaml
# Notes app.
#
# Next steps:
#   1. Run `holo docker up <stack>`.
services:
  "[[ name ]]":
    image: "example/notes:1.4"
    hostname: "[[ name ]].internal"
    restart: unless-stopped
    user: "${HOLO_UID:?run holo config set uid <uid>}:${HOLO_GID:?run holo config set gid <gid>}"
    environment:
      TZ: "${HOLO_TIMEZONE}"
    volumes:
      - "${HOLO_DATA_DIR}/[[ name ]]:/data"
      - type: bind
        source: "${DOCUMENTS_DIR:?run holo env set DOCUMENTS_DIR}"
        target: /documents
        read_only: [[ read_only ]]
[% if expose == "lan" %]
    ports:
      - "[[ port ]]:8080"
[% else %]
    labels:
      holo.ingress: direct
      holo.port: "8080"
[% endif %]
```

- `[[ name ]]` is the service name, and `[[ <question> ]]` is an answer. holo
  leaves `${NAME}` and `{{ … }}` as they are.
- `[[ ]]` can hold only one name, on one line.
- Put the answer to a `text` question between double quotes. An answer cannot
  hold `"` or `\`, so it can then never break the file.
- `[% if … %]`, `[% elif … %]`, `[% else %]` and `[% endif %]` choose between
  lines. Each tag stands alone on its line. A condition can use `==`, `!=`,
  `and`, `or`, `not` and parentheses.
- holo asks a question with `when` only for some answers. Use its name only
  inside an `if` for the same answers.
- If the file needs `[[` for something else, such as a shell test or a nested
  list, put those lines between `[% raw %]` and `[% endraw %]`.
- A template is one file, so it cannot use a top-level `include` (nested
  `include` keys inside a service stay valid) or `extends`. For reuse inside
  the same file, use YAML anchors (`x-common: &common` and `<<: *common`).
  Rendered `compose.yml` must be a single YAML document with LF or CRLF line
  endings, no UTF-8 BOM, and plain or simply quoted top-level keys. Indent
  sequence items (`- item`) under their top-level key instead of starting them
  at column 0. Because holo checks for `extends` without Docker, avoid a lone
  `extends` scalar (`MODE: extends` or `MODE: "extends"`), an indented
  `extends:` line inside a block scalar, a quoted `"extends"`
  in a comment, an inline `#` comment mentioning `extends` after a quote on the
  same line (such as `image: "nginx" # see: extends`), or quoted prose placing
  `extends` between YAML punctuation (such as `"Modes: extends, replaces"`).
- One service must have the name `[[ name ]]`. The name of each other service
  must start with `[[ name ]]-`, such as `[[ name ]]-db`.
- Follow [the conventions that holo checks](services.md#conventions-that-holo-checks).
- If a template marks database folders with `holo.btrfs.nocow`, each literal
  path without `$` must resolve across all `volumes` and `tmpfs` mounts to a
  writable bind under `${HOLO_DATA_DIR}/`. `holo docker templates check`
  checks both map and list label forms. See
  [Disable btrfs copy-on-write for database folders](services.md#disable-btrfs-copy-on-write-for-database-folders).
- If you add another service to a template, publish a major release and say so
  in its notes. `holo update` does not check that the new service name is free
  in the stack.

A template cannot be an ingress controller, such as Traefik. The label
`holo.ingress.controller`, any label key containing `$` whose prefix matches
`holo.ingress.controller` (including keys starting with `$`), and YAML
verbatim (`!<...>`) or `!!binary` tags anywhere in `compose.yml` make a
template invalid. Controllers belong in holo itself.
[Open an issue](https://github.com/l3uddz/holo/issues) for one.

### Check your templates

```sh
holo docker templates check .
```

holo checks each template in the folder with every combination of `choice` and
`yes-no` answers, up to 256. It needs `docker compose`, but it starts nothing
and changes nothing:

```text
✓ template notes is valid
```

An error names the template, the answers and the problem, and holo exits with
1. Run this command in the CI of your repository, because `holo update` does
not run the check with Compose on the hosts of your users.

### Render a template locally

```sh
holo docker templates render ./notes --service notes-test --set expose=lan --set port=8080
holo docker templates render ./notes --service smoke-notes --answers answers.toml --output /tmp/compose.yml
```

`holo docker templates render <template-folder>` renders one local template
folder without prompts, network access, or Docker, and writes the managed
`compose.yml` to stdout or `--output <file>`. It uses the same rules, defaults,
and managed header format as `holo docker new`, recording
`repo=holo.local/templates` and `version=0.0.0` so `holo update` and
`holo docker configure` never fetch it from GitHub.

- `--service <name>` sets `[[ name ]]` and the header service name (default:
  the template folder name).
- `--answers <file>` reads a flat TOML file with top-level
  `<question> = <answer>` entries (strings for `text` and `choice`, booleans
  for `yes-no`). For CI smoke fixtures that also hold `[env]` or timeouts,
  extract `[answers]` into a flat file first.
- `--set <question>=<answer>` (repeatable) overrides matching keys from
  `--answers`.
- `--output <file>` writes the file atomically, creates missing parent
  directories, and refuses to overwrite `compose.yml`, `template.toml`, or
  `--answers`.

## Publish templates

Each top-level folder that holds both files is a template. holo ignores
everything else. holo reads the latest release of the repository, which needs:

- A tag `vMAJOR.MINOR.PATCH`, higher than the one before.
- An asset `holo-templates.tar.gz` with the template folders at its top level.
- An asset `SHA256SUMS` with the checksum of that archive.

With the GitHub CLI, in the folder of the repository:

```sh
holo docker templates check . &&
tar -czf holo-templates.tar.gz */ &&
sha256sum holo-templates.tar.gz > SHA256SUMS &&
gh release create v1.0.0 holo-templates.tar.gz SHA256SUMS
```

If you rename a question or remove a choice, `holo update` leaves the files
that used it alone, and asks their users to run `holo docker configure`. Give
each new question a `default`, so that existing services update on their own.
The default must not change what an existing service does.

## If something goes wrong

- If holo says that a repository is not in `template_repos`, and you trust it,
  run the command that the error shows.
- If holo cannot read a repository, `holo docker new` stops and does not try
  the next one. Check the name with `holo config get template_repos`, or give
  the full name of a template in another repository.
- If GitHub answers with a rate limit, wait, or give holo a token. See
  [The GitHub token](updating.md#the-github-token).
- If holo warns that a template is invalid, tell the owner of the repository.
  The other templates still work. If the message says that a newer holo may
  know a key or a type, run `holo update` first.
- If `holo docker configure` says that the file was changed by hand, copy your
  changes to `compose.local.yml`. Then run
  `holo docker configure --force <service>`, which replaces the file.
- If `holo update` names `holo docker configure` for a service, the new
  release needs an answer from you. Run that command.
- If `holo docker new` says that a name is already in use, choose another
  service name. A template can make helper services, such as `notes-db`
  beside `notes`.
