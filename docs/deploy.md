# Deploying stacks

This page helps you start, stop, check and list the stacks of a host, and
turn services on or off. It also explains what `holo docker up` does, step
by step. For other terms, see [Words holo uses](README.md#words-holo-uses).

## The commands

| Command | What it does |
| --- | --- |
| `holo docker up [<stack>…]` | Write the generated Compose files, create missing networks and bind-mount paths, log in to GHCR when needed, pull images, run `up -d --remove-orphans`, and remove replaced images |
| `holo docker down [<stack>…]` | Write the generated Compose files and run `down --remove-orphans` (keeps the network) |
| `holo docker config [<stack>…]` | Write the generated Compose files and validate them with `docker compose config --quiet` |
| `holo docker ls [<stack>…]` | List services and their enabled state |
| `holo docker ps [<stack>…]` | Show managed containers and their status |
| `holo docker logs <service> [--compose-service <name>] [-f] [--tail <n>] [--since <time>] [-t]` | Show or follow logs of a service's container |
| `holo docker restart <service> [--compose-service <name>]` | Restart a service's container |
| `holo docker exec <service> [--compose-service <name>] [-u <user>] [-w <dir>] [-T] -- <command…>` | Run a command inside a service's running container |
| `holo docker enable <service>` | Remove the `.disabled` marker of the service |
| `holo docker disable <service>` | Create the `.disabled` marker of the service |
| `holo docker new [<stack>/]<name> --image <image> [--public <port> \| --private <port> \| --direct <port>]` | Create a service from the general template of holo. See [Services](services.md) |
| `holo docker new [<stack>/]<name> --template <template> [--set <question>=<answer>]` | Create a service from a built-in template, see [Services](services.md), or from a [community template](templates.md) |
| `holo docker configure <service> [--set <question>=<answer>] [--force]` | Change the answers of a service from a [community template](templates.md) |
| `holo docker templates [--json]` | List the templates |
| `holo docker templates check <folder>` | Check a folder of templates before you publish them |
| `holo docker templates render <template-folder> [--service <name>] [--answers <file>] [--set <question>=<answer>] [--output <file>]` | Render one local template folder non-interactively to stdout or a file |
| `holo docker override <service> [--label K=V] [--env K=V] [--unset-label K] [--unset-env K] [--compose-service <name>]` | Change `compose.local.yml` for the service, or open it in your editor, then validate the stack. See [Services](services.md#change-a-service-on-one-host-holo-docker-override) |

`up`, `down`, `config`, `ls`, and `ps` act on the stacks that you name, in that
order. If you name none, they act on every registered stack, with the
[infra stack](stacks.md#the-infra-stack) first (last for `down`). See
[Several stacks](stacks.md#several-stacks).

`up`, `down`, and `config` take an exclusive lock for one stack at a time so
two commands cannot change the same stack's generated files or containers at
once. holo keeps each lock file at `locks/stack-<name>.lock` in the
configuration directory (outside the stack folder), along with
`locks/networks.lock` to coordinate network creation during `up` with
unused-network cleanup at the end of `up` and `down`. `locks` and its lock
files must not be symbolic links. If another holo command already holds that
stack's lock, holo fails right away without changing any file or running
`docker`. If another `up` holds a shared `networks.lock`, unused-network
cleanup skips that run and reclaims any unused networks on the next run.
`ls`, `ps`, `logs`, `restart`, and `exec` take no lock.

A `<service>` is its address: its name, such as `plex`, or `media/plex`
when two stacks have that name. holo finds it in the registered stack that
has it.

## Start a stack

```sh
holo docker up media
```

`up` makes the stack run as its files describe. It also stops the
containers of services that you removed or disabled, because Compose runs
with `--remove-orphans`. The last line is `✓ stack is up`.

## Stop a stack

```sh
holo docker down media
```

`down` stops and removes the containers of the stack. It keeps the network,
so that other stacks and containers can still use it.

Before it stops anything, `down` reads the resolved configuration and does
the same folder check as `up`. See [Shared hosts](stacks.md#shared-hosts).
If holo cannot read the configuration, it warns and skips the check. Then
`down` still runs.

## Check a stack

```sh
holo docker config media
```

`config` writes the generated files and asks Compose to read the stack. It
starts nothing. It logs `configuration is valid` when every check passes. If
Compose finds a problem, holo shows the Compose error message, so that you
can fix it. It also validates `holo.btrfs.nocow` labels (without creating
folders or changing flags) and warns about services that break holo's
[conventions](services.md#conventions-that-holo-checks), and so does `up`.
Both commands check and show bind mounts using the path on the host.
For example, if Compose reports `/other/a$$b`, the warning shows `/other/a$b`.

## List services

```sh
holo docker ls
```

`ls` shows one line for each service: `enabled` or `disabled`, then its
name. With more than one stack, it shows each service as `<stack>/<name>`.

## Check containers, logs, restart and exec

```sh
holo docker ps
holo docker logs plex --tail 100 -f
holo docker restart plex
holo docker exec plex -- sh
```

`ps` lists the holo-managed containers of the selected stacks in columns:
service address, container name, state, and status. It writes no generated
files. `ps`, `logs`, `restart`, and `exec` ignore any container whose
`com.docker.compose.project.working_dir` label points to another existing
folder on the host.

`logs`, `restart`, and `exec` find the container by service address
(`<name>` or `<stack>/<name>`). You can target a helper container either
directly by the name shown in `holo docker ps` (such as
`holo docker logs dockflare-cloudflared` or
`holo docker logs infra/dockflare-cloudflared`) or with
`--compose-service <name>` on its owning service (such as
`holo docker logs dockflare --compose-service dockflare-cloudflared`).

- `logs` streams directly from `docker logs` and exits with `docker`'s exit
  code. Use `-f` (`--follow`), `--tail <n>`, `--since <time>`, and `-t`
  (`--timestamps`).
- `restart` restarts all matching containers of the service with `docker
  restart`.
- `exec` runs a command inside the service's running container with `docker
  exec -i` and exits with `docker`'s exit code. holo adds `-t` when stdin
  and stdout are terminals unless you pass `-T` (`--no-tty`). Use `-u`
  (`--user`) and `-w` (`--workdir`) to pick the user or folder inside the
  container. holo never logs the command arguments.

If you press `Ctrl-C` or `Ctrl-\` during `logs` or `exec`, holo
waits for the Docker client to finish and returns its exit code.
If holo can't read the signal settings from `/proc/self/status`, it keeps
the shell's settings for both signals. An interrupt can then end holo
before the Docker client finishes.

## Turn a service on or off

```sh
holo docker disable plex
holo docker up media
holo docker enable plex
holo docker up media
```

`holo docker disable` creates an empty `.disabled` file in the service
folder. `holo docker enable` removes it. Neither command runs `docker`. The
next `holo docker up` of the stack applies the change. If `up` then fails
with `no service selected`, no service is left in the stack: run
`holo docker down <stack>` instead. To park a whole stack, see
[Park a stack](stacks.md#park-a-stack-holo-stack-disable).

## What `holo docker up` does

`up` does these steps for each stack, in this order:

1. It warns about service names that another registered stack also uses,
   and about variables set in two places. See
   [Variables in two places](#variables-in-two-places).
2. It writes the generated Compose files. See
   [Generated files](#generated-files).
3. It reads the resolved configuration of the stack.
4. It stops if containers of another folder use the Compose project of the
   stack. See [Shared hosts](stacks.md#shared-hosts).
5. It checks the default network configuration, validates `holo.btrfs.nocow`
   labels, validates `holo.networks` and network name collisions, and writes
   `.compose.auto.networks.yml` if any service uses a cross-stack link. See
   [Networks](networks.md).
6. It writes the routes into `.compose.auto.ingress.yml`. See
   [Routes](routes.md).
7. It creates the missing bind-mount paths under `data_dir`, and on btrfs
   creates and flags declared `holo.btrfs.nocow` folders with `+C` (skipping
   non-btrfs paths quietly and warning about existing non-`+C` or unreadable
   files without modifying them). See [Bind mounts](#bind-mounts) and
   [Disable btrfs copy-on-write for database folders](services.md#disable-btrfs-copy-on-write-for-database-folders).
8. It creates the networks that are missing, and attaches running or stopped
   ingress controllers (`cloudflared` or `caddy`) to this stack's ingress
   networks. If the stack has a controller without `network_mode`, holo
   also attaches it to the tunnel or direct networks of every registered
   stack, and detaches it from those of stacks that are no longer
   registered. It shows one line for each attach, such as `attached tunnel
   controller dockflare-cloudflared to holo_tunnel_apps`, and one for each
   detach. See [Networks](#networks).
9. If holo manages DNS, it creates missing records for direct routes and
   reads existing records for tunnel routes. See
   [DNS records](caddy.md#dns-records).
10. If the stack uses an image from GHCR (GitHub Container Registry) and a
    token is set, it logs in to GHCR. See [GHCR login](#ghcr-login).
11. It pulls the images. It shows one line when each image starts and
    ends, and hides the progress of each layer.
12. It deletes eligible DNS records for services in the active Compose
    configuration, including services that switch to a tunnel route. It
    warns if an address record can still block a tunnel route.
13. It reads which images the stack's containers use.
14. It starts the containers with `docker compose up -d --remove-orphans`.
    Then it attaches the stack's controllers again, in case Compose created
    or recreated them. It does this also when this step fails, unless you
    interrupted holo.
15. It warns if no container serves the routes. See
    [Tunnel controllers](routes.md#tunnel-controllers).
16. It deletes eligible DNS records for services outside the active Compose
    configuration.
17. It removes the images that the stack replaced. See
    [Replaced images](#replaced-images).

If holo cannot read the resolved configuration in step 3 or find the project
name, it warns `skipping host checks`. It skips the folder and default
network checks, routes, bind-mount paths, controller attachment, DNS
records, and the steps for replaced images. The networks it creates then get
no `com.docker.compose.project` label.

### Generated files

holo writes `.compose.auto.yml`. It also writes `.compose.auto.labels.yml`
when Compose lists one or more services, `.compose.auto.networks.yml` when a
service joins a cross-stack link network, and `.compose.auto.ingress.yml` when
a service gets a route or joins an ingress network.
Keep `.compose.auto*.yml` out of version control.

To list services, holo writes a temporary auto file beside `.compose.auto.yml`.
Compose reads the temporary file from the same stack folder and leaves the
generated override files out of the listing. holo keeps the old auto and
labels files while Compose lists services. It then replaces the labels file,
or removes it if the listing is empty or fails. It immediately replaces
the auto file. Later Compose commands use the final file names.

holo keeps the previous link-networks and ingress files while Compose reads the
configuration for planning. That read leaves both files out. holo replaces each
file when the plan adds link networks or routes, and removes an old file on an
empty plan or a failed resolution. `down` leaves both files out of its Compose
commands and removes them after Compose returns.

`.compose.auto.yml` sets the default network of the stack to
`<docker_network>_<stack>`. It includes every enabled service, sorted by path
in byte order. A regular `.disabled` file in a service folder leaves the
service out. holo skips hidden folders.

`holo docker config` logs the line `generated .compose.auto.yml for network
<network> with <n> service(s)`. `up` logs it once the stack passes the
project folder check, so a refused `up` doesn't log it. `down` needs the
files only so that Compose finds the stack's containers, so it logs the line
only with `-v`.

### Networks

The default network of stack `<stack>` is the external network
`<docker_network>_<stack>`, such as `holo_apps`. Every service that does not
name its own `networks` joins it, isolated from other stacks. `holo docker up`
creates the stack's default network, any missing `--internal` link networks
(`holo_link_<name>`), and any missing `--internal` per-stack ingress networks
(`holo_tunnel_<stack>`, `holo_direct_<stack>`). `down` keeps the stack's own
networks. At the end of `up` and `down`, holo removes the link networks and
the networks of removed stacks that no container uses. See
[Networks](networks.md#unused-networks).

### Labels

Every service gets the labels `holo.managed=true` and
`holo.stack=<stack folder name>`, merged with its own labels. The network
that holo creates gets `holo.managed=true`. The stack's default and
ingress networks that holo creates also get `com.docker.compose.project`
with the stack's Compose project name. Networks that already exist keep
their labels. To find the containers of a
stack, run, for example:

```sh
docker ps --filter label=holo.stack=mystack
```

The labels cover every service that Compose resolves, including services
behind any profile. If holo cannot list the services, it warns and continues
without labels. Stack folder names must be UTF-8.

While `autoheal_label` is set, services also get that label, set to `true`.
See [Autoheal](autoheal.md).

### Bind mounts

A bind mount maps a folder on the host into a container. Before `up` starts
containers, holo creates the missing bind-mount sources inside `data_dir`.

- If the last part of a missing path contains a dot, holo treats it as a
  file. It creates only the parent folder.
- New folders get mode `0750`, so other users cannot read the data of a
  service. A stricter umask (default permission filter) narrows the mode. A
  default ACL (access control list) on `data_dir` still applies, but grants
  no more than read and enter.
- holo never changes a folder that exists. To tighten an older one, run
  `chmod 750 <data_dir>/<name>`.
- holo skips paths outside `data_dir`, paths with `..`, and any path that
  already exists, including files, sockets, and symbolic links. If holo
  cannot inspect a path because a parent folder denies permission, `up`
  fails with that error.

### Replaced images

After `up -d`, holo removes the images that the containers of the stack used
before, and that none of its containers use now. It removes them one at a
time with `docker image rm --no-prune`. Docker refuses an image that any
container still uses.

holo removes an image only when it has no tag, or when its one tag is the
plain tag that the stack used. holo keeps an image in these cases:

- A service of the stack still names the image, by its ID or by the
  reference that the stack used. This applies even when the service has no
  containers.
- The image has another tag. To keep an image, give it a tag with
  `docker tag`.
- A container on the host has an `image` mount.
- A listing or a lookup fails. The listing of the containers of the host
  gets one retry.

This step never fails `up`. Docker cannot report every image that you still
need. It misses stopped stacks with no containers, inactive Compose
profiles, and Dockerfiles that name a local image. holo guards only against
what the stacks of this host do. For the older behavior, see
[The old image prune](upgrade-notes.md#the-old-image-prune).

### GHCR login

holo logs in to GHCR only for a stack that needs it. A stack needs it when
one of its services uses an image whose name starts with `ghcr.io/`, or
builds an image, because a Dockerfile can pull from GHCR. holo reads the
resolved configuration, so an image set through a variable counts too. For
any other stack, `up` shows `· no image from ghcr.io; skipping GHCR login`.
If holo cannot read the resolved configuration, it logs in whenever a token
is set.

When the stack needs the login and `GHCR_TOKEN` is set, holo runs
`docker login ghcr.io` as `GHCR_USER`. `GHCR_USER` is the current user by
default. holo gives the token on stdin and shows the user masked.

For each of the two names, holo uses the first source with a non-empty
value. It reads the environment of holo first, then `holo env`, and then the
stack `.env` file. Running `holo env set GHCR_TOKEN` is enough. An empty
variable in the environment falls through to the next source here. A Compose
file that reads `${GHCR_TOKEN}` still sees it as empty.

### Variables in two places

`up` and `config` warn about each name that both `holo env` and the stack
`.env` file set. The warning says which value `docker compose` uses.
`config` reads `.env` only when key settings exist in `holo env`. `down`
never reads it.

Compose files and `.env` files can use `HOLO_*` preferences and key settings
from `holo env`. See
[Use a preference in a stack](configuration.md#use-a-preference-in-a-stack).

### Secrets

holo never prints the output of `docker compose config`. It discards the
diagnostics of Compose while it reads the bind mounts, and it never shows a
line of `.env` that it cannot parse. `holo docker config` shows the Compose
error messages, so that you can fix them. Like `docker compose` itself,
those messages can quote values. holo hides the value in two of them: an
env file that Compose cannot read, and a value with a broken `${`. It
shows the file or the field, and drops the rest of the message.

## Keep stacks in git

If a stack folder is in a git repository, run `holo docker up <stack>`
or `holo docker down <stack>` as usual. After the command succeeds, holo
looks for changes across the repository. Stacks that share a repository
get one offer. holo leaves generated `.compose.auto*.yml` files out of
the offer.

If you run the command in a terminal, holo lists the changed files and
asks whether to commit them. Press Enter to leave them as they are.
If holo finds untracked env files, it asks about them separately. These
are files named `.env`, `.env.<name>` or `<name>.env`, `env.toml`,
where `holo env` keeps its values, and `env.toml.<name>`, such as the
`env.toml.replaced-<time>` copy that a restore keeps. They can hold
secrets. If such a file
is already tracked, holo lists it with the other changes. After a commit,
holo asks whether to push if the branch has an upstream, the branch it
tracks.

holo makes no offer when the repository has unmerged files, such as after
a `git stash pop` with a conflict, because adding them would mark the
conflict as resolved. Resolve them first. holo also skips the offer during
a merge, cherry-pick, revert, rebase, or detached HEAD. holo also makes no
offer with `-q`, which shows only warnings and errors. holo always uses the
repository that holds the stack folder, even when `GIT_DIR` is set.

If standard input or standard error is not connected to a terminal, holo
asks nothing. It shows the change count and the git commands to review,
add, commit and push the files. Review the changes with `git status` first,
and add only the files you want to keep. Never add an env file or holo's
`env.toml` to a repository that others can read.

### Guidance for coding agents

Before the commit offer, holo offers once to add its guidance for coding
agents to the repository. For a stack outside git, holo uses `stacks_dir`
when the stack is inside it. It makes this offer only when that folder's
`AGENTS.md` has no guidance block yet and is not a link. If you run the command in a
terminal, holo asks:

```text
Add holo's guidance for coding agents to AGENTS.md, CLAUDE.md and GEMINI.md in /home/user/holo? [y/N]
```

Answer `y` to write the files, as `holo agent init` does. The commit offer
that follows then lists them. Press Enter to leave the files as they are.
Without a terminal, holo asks nothing and notes the command
`holo agent init` instead. Either way, holo remembers the repository and
does not offer again. It keeps the list in
`$XDG_STATE_HOME/holo/agent-guidance-offered` when `XDG_STATE_HOME` is an
absolute path, and otherwise in `~/.local/state/holo/agent-guidance-offered`. To get the offer again, remove the repository's line
from that file. See [Coding agents](agents.md) for what holo writes.

### Make live changes on a branch

holo reads and writes the stack folders that `holo stack ls` shows. Make a
change that you want to deploy on a branch in that checkout, not in a git
worktree or another clone: holo never sees those. After the merge, switch
back to the default branch and pull.

If you run `holo docker new`, `override`, `config`, `up` or `down` inside a
git worktree of that repository, holo warns:

```text
! /home/user/holo-feature is another checkout of the repository of stack `apps`; holo acts only on registered stacks, in /home/user/holo
```

holo still acts on the folder that the warning names. Move the change to a
branch in that folder.

## If something goes wrong

- If you press Ctrl-C during `holo docker up`, `down` or `config`, holo
  lets the active Docker command stop and prints `interrupted by SIGINT`.
  It exits with 130. For SIGTERM it exits with 143, and for SIGHUP it exits
  with 129. If the signal arrives before `up` or `down` starts to change
  the containers, holo puts back the generated files as they were. Once
  Compose has started to change the containers, holo keeps the new files,
  because they describe what Docker runs. A second signal forces the
  active Docker command to stop, prints
  `interrupted by SIGTERM; stopped at once` (with the name of that
  signal), and ends holo at once.
- If holo shows `failed to read <file>: line <n>` and says that it hides
  the rest, Compose cannot read that env file. Compose's message can quote
  a value, also over several lines, so holo leaves out the rest of it and
  every later line. Check that line and the lines above it:
  an unclosed quote shows up at a later line.
- If `up` warns `skipping host checks`, holo cannot read the resolved
  configuration. Run `holo docker config <stack>` for details.
- If `up` stops with a hint such as `run holo config set uid <uid>`, set
  that preference. See [Configuration](configuration.md).
- If holo reports that the base `compose.yml` sets `networks.default`,
  remove those fields. It can set only the name. See
  [What a stack holds](stacks.md#what-a-stack-holds).
- If `up` refuses a stack because it is disabled, run
  `holo stack enable <name>` first.
- If an enabled service's `compose.yml` or service folder links to a missing
  target, `up` and `config` stop before running Compose. Restore the target
  (or mount the filesystem) to keep the service. To remove the service,
  delete the link. If it was the last service and the stack has no base
  `compose.yml`, `up` says `nothing starts` and leaves the containers
  running. Run `holo docker down <stack>` to stop them. Otherwise, run
  `holo docker up <stack>` to remove the service's containers. holo skips a
  broken link for the optional `compose.local.yml`.
- If `up` or `config` says `cannot check the services of stack folder`,
  holo cannot enter a folder in the stack to look for its `compose.yml`.
  Make that folder readable for holo, or move it out of the stack folder.
  holo stops before it changes anything, so it never removes the containers
  of a service it could not read.
- If `up` fails with `no service selected`, the stack has no enabled
  service left, and its containers keep running. Run
  `holo docker down <stack>` to stop them.
- If `up`, `down` or `config` says `another holo command is already running on
  stack`, wait for the other command on that stack to finish and run it again.
- If `up` or `down` says that containers of another folder also use the
  Compose project, two folders have the same project name. See
  [Shared hosts](stacks.md#shared-hosts).
- If an image stays after `up`, holo kept it for one of the reasons in
  [Replaced images](#replaced-images). Its warning or note says why.
- If a git command fails, read its message on stderr. The deploy still
  succeeds. If a commit fails after staging, use `git status` to see
  which files are staged.
