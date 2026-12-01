# Getting started

This page helps you install holo, make a first stack with one service, and
deploy it. It also shows how holo output looks. For the words that this page
uses, see [Words holo uses](README.md#words-holo-uses).

## Before you start

You need a Linux host with Docker and Docker Compose v2.20.3 or later. Your
user must be able to run `docker`.

## Install holo

Install holo as [Install](../README.md#install) in the README says. Then
make sure that holo runs:

```sh
holo --version
```

## Set the user that containers run as

The services that holo makes run as the user and group that you set. Use your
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

A stack is a folder with one folder for each service. Make one named
`media`:

```sh
holo stack new media
```

You see:

```text
✓ created and registered stack `media` at /home/alice/holo/media
· add a service with `holo docker new media/<service> --image <image>`
```

holo makes the folder in `stacks_dir`, which is `~/holo` by default. It also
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

holo writes `whoami/compose.yml` in the stack. Open it and read it. The
container keeps its data in `<data_dir>/whoami`. `data_dir` is `/opt` by
default. holo creates that folder when you deploy, as the user who runs
holo. So make sure that this user can create folders in `data_dir`, or set
`data_dir` to another folder. See [Services](services.md) for what the file
holds, and for how to change it.

## Deploy the stack

Make sure that Compose accepts the stack, then start it:

```sh
holo docker config media
holo docker up media
```

`holo docker config` writes the files that holo generates, and asks Compose
to read the stack. `holo docker up` starts the containers. For what `up`
does step by step, see [Deploying stacks](deploy.md).

List the services and whether they are enabled:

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

holo writes its messages to stderr. Command results, such as the list of
`holo docker ls`, go to stdout. By default, holo shows one line for each
step. Each line starts with an icon:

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

These options change how much holo shows:

| Option | What holo shows |
| --- | --- |
| none | The `info` level: a line for each step. |
| `-q` | Warnings and errors only. |
| `-v` | Also debug output: every command that holo runs. |
| `-vv` | Also trace output: the variables that holo exports. |

With `-v` and `-vv`, lines show timestamps, targets and level names instead
of icons. Trace output masks the value of every variable that is not a
`HOLO_*` preference.

## If something goes wrong

- If holo says `no stacks are registered`, make a stack first. See [Make a stack](#make-a-stack).
- If Compose stops with `run holo config set uid <uid>` or
  `gid <gid>`, set those preferences. See
  [Set the user that containers run as](#set-the-user-that-containers-run-as).
- If `holo docker up` fails with `failed to create` and a folder in
  `data_dir`, your user cannot write to `data_dir`. Set `data_dir` to a folder that your
  user can write to, such as `holo config set data_dir /srv/apps`, or create
  the folder of the service yourself.
- If `holo docker up` fails with an error of Compose, run
  `holo docker config <stack>`. It shows the error of Compose, so that you
  can fix the file.
- If you want more detail, add `-v` to the command. holo then shows every
  command that it runs.
