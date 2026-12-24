# Getting started

This page helps you install holo, create a first stack with one service, and
deploy it. It also shows how holo output looks. For the words that this page
uses, see [Words holo uses](README.md#words-holo-uses).

## Before you start

You need a Linux host with Docker and Docker Compose v2.20.3 or later. Your
user must be able to run `docker`. For backups, you also need a static
`restic` 0.18.0 or newer binary (and `rclone` for remote backups). To prepare
a new server, see [Set up a host](host-setup.md).

## Install holo

Each release has one file for x86_64 Linux,
`holo-x86_64-unknown-linux-musl.tar.gz`, and a checksum file,
`SHA256SUMS`. A checksum lets you check that the download is intact.
Download both from the latest release, check the archive, and install the
binary into `~/.local/bin`:

```sh
cd "$(mktemp -d)"
base=https://github.com/l3uddz/holo/releases/latest/download
curl -fsSLO "$base/holo-x86_64-unknown-linux-musl.tar.gz"
curl -fsSLO "$base/SHA256SUMS"
sha256sum -c SHA256SUMS
tar -xzf holo-x86_64-unknown-linux-musl.tar.gz holo
install -D -m 0755 holo ~/.local/bin/holo
```

`sha256sum` shows:

```text
holo-x86_64-unknown-linux-musl.tar.gz: OK
```

If `~/.local/bin` is not on your `PATH`, add it in your shell's startup
file, such as `~/.bashrc`:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

Then make sure that holo runs:

```sh
holo --version
```

Install holo into a folder that your user can write to, such as
`~/.local/bin`. `holo update` replaces the binary in that folder, so it
cannot update a copy in a folder that only root can write to, such as
`/usr/local/bin`. See [Updating holo](updating.md).

To install a specific version, replace `latest/download` with
`download/<tag>`, such as `download/v0.17.2`.

## Set the user that containers run as

The services that holo creates run as the user and group that you set. Use your
own user, or another user that owns the app data. `id -u` and `id -g` show
the numbers of your user:

```sh
holo config set uid "$(id -u)"
holo config set gid "$(id -g)"
holo config set timezone Europe/London
```

`timezone` is optional. Without it, containers use UTC. For every
preference, see [Configuration](configuration.md).

## Make a stack

A stack is a folder with one folder for each service. Create one named
`media`:

```sh
holo stack new media
```

You see:

```text
✓ created and registered stack `media` at /home/alice/holo/media
· add a service with `holo docker new media/<service> --image <image>`
```

holo creates the folder in `stacks_dir`, which is `~/holo` by default. It also
registers the stack, so that holo knows it. See [Stacks](stacks.md).

## Add a service

Add a service named `whoami` from a container image:

```sh
holo docker new whoami --image traefik/whoami:v1.10
```

You see:

```text
✓ created /home/alice/holo/media/whoami/compose.yml; review it, then run `holo docker up media`
```

holo puts the service in `media`, because it is the only stack apart from
`infra`, the stack for host-wide services. If you have more stacks, name the
stack in the address, such as `holo docker new media/whoami`.

holo writes `whoami/compose.yml` in the stack. Read the file to see what
holo generated. See [Services](services.md) for what the file holds and how
to change it.

The container keeps its data in `<data_dir>/whoami`. `data_dir` is `/opt` by
default. When you deploy, holo creates that folder as the user who runs
holo. Make sure that this user can create folders in `data_dir`, or set
`data_dir` to another folder.

## Deploy the stack

First, make sure that Compose accepts the stack. Then start it:

```sh
holo docker config media
holo docker up media
```

`holo docker config` writes the files that holo generates and asks Compose
to read the stack. `holo docker up` starts the containers. For what `up`
does step by step, see [Deploying stacks](deploy.md).

List the services and their enabled state:

```sh
holo docker ls
```

You see:

```text
enabled   whoami
```

The service now runs on the host. To reach it from the internet, give it a
route. See [Routes](routes.md).

## How output looks

holo writes its messages to stderr (standard error). Command results, such
as the list from `holo docker ls`, go to stdout (standard output). By
default, holo shows one line for each step. Each line starts with an icon:

| Icon | Meaning |
| --- | --- |
| `→` | A step starts. |
| `✓` | A step finished. |
| `·` | A note. |
| `!` | A warning. |
| `✗` | An error. |

The output of `docker` appears live under the step that ran it, indented by
four spaces, as plain lines:

```text
→ ensuring bind-mount paths under /opt exist
    created /opt/redis
✓ bind-mount paths ready: 1 created, 0 existed
→ pulling images
     Image redis:alpine Pulled
→ starting containers
     Container stack-redis-1 Started
→ removing images the stack replaced
    removed image 73aaf090f3d8
✓ removed 1 replaced image(s)
✓ stack is up
```

holo colors the icons only when stderr is a terminal and `NO_COLOR` is not
set.

These flags change how much holo shows:

| Flag | What holo shows |
| --- | --- |
| none | The `info` level: a line for each step. |
| `-q` | Warnings and errors only. |
| `-v` | Info lines and debug output: every command that holo runs. |
| `-vv` | Info, debug, and trace output: the variables that holo exports. |

With `-v` and `-vv`, lines show timestamps, targets, and level names instead
of icons. Trace output masks the value of every variable that is not a
`HOLO_*` preference.

### JSON output

Pass `--json` to print structured JSON on stdout for scripts and checks.
These read-only listing and status commands accept `--json`:

- `holo config list --json`
- `holo stack ls --json`
- `holo docker ls --json` and `holo docker ps --json`
- `holo backup ls --json` (including `--remote` and `--all`) and `holo backup show --json`
- `holo system btrfs status --json` and `holo system doctor --json`
- `holo plugin ls --json`

`holo env` and `holo system btrfs nocow` do not accept `--json`, and `holo backup show --json` masks stored
`holo env` values in exclusion rules and archive errors. `holo system doctor --json`
keeps its exit code (`0` when all checks pass or warn, `1` when any check fails).

## Shell completions

Generate tab completions for `bash`, `zsh`, `fish`, `elvish`, or `powershell`:

```sh
mkdir -p ~/.local/share/bash-completion/completions
holo completions bash > ~/.local/share/bash-completion/completions/holo

mkdir -p ~/.zfunc
holo completions zsh > ~/.zfunc/_holo

mkdir -p ~/.config/fish/completions
holo completions fish > ~/.config/fish/completions/holo.fish
```

`holo completions <shell>` writes the script to stdout and exits with `0`.

## If something goes wrong

- If holo says `no stacks are registered`, create a stack first. See [Make a stack](#make-a-stack).
- If Compose stops with `run holo config set uid <uid>` or
  `gid <gid>`, set those preferences. See
  [Set the user that containers run as](#set-the-user-that-containers-run-as).
- If `holo docker up` fails with `failed to create` and a folder in
  `data_dir`, your user cannot write to `data_dir`. Set `data_dir` to a folder that your
  user can write to, such as `holo config set data_dir /srv/apps`, or create
  the service folder yourself.
- If `holo docker up` fails with a Compose error, run
  `holo docker config <stack>`. It shows the Compose error, so that you
  can fix the file.
- If you want more detail, add `-v` to the command. holo then shows every
  command that it runs.
