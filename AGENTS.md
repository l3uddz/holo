# Agent guide

## Layout

Cargo workspace; run commands from the repository root.

- `crates/holo`: the binary. Parses the CLI, sets up logging, loads the
  config, dispatches built-in commands, and runs external `holo-<name>`
  plugins (`src/plugin.rs`): a managed plugin first, else one from `PATH`.
- `crates/holo-config`: host preferences (`holo config`), stored as TOML and
  exported to child processes as `HOLO_*` variables. `src/key.rs` is the single
  list of keys, defaults and validation; add new preferences there. The two
  defaults that depend on `HOME`, `stacks_dir` and `backup_dir`, come from
  `src/lib.rs` when the config loads. `src/env.rs`
  stores the variables of `holo env` in `env.toml` (mode 0600) and masks their
  values, and `src/env_cli.rs` is the `holo env` command. `src/lock.rs` wraps
  `holo-sys`'s advisory locks for config and env changes plus the backup lock,
  and `src/save.rs` saves either file through `holo-sys`'s durable atomic
  writer.
- `crates/holo-docker-core`: non-CLI Docker and stack primitives shared by
  `holo-docker`, `holo-templates` and `holo-backup`. `files.rs` writes
  generated files atomically through `holo-sys` and re-exports `holo-sys`'s
  directory-relative file operations (`Dir`, `Entry`, `Version`),
  `interrupt.rs` handles signals and stops child process groups, `exec.rs`
  runs `docker` with `Runner` and shows its output indented under the step,
  `lock.rs` takes the exclusive per-stack advisory lock
  (`locks/stack-<name>.lock` under the config directory) and the cross-stack
  network lifecycle lock (`locks/networks.lock`), `socket.rs` detects the
  Docker socket's GID (`HOLO_DOCKER_GID`), `dotenv.rs` reads a stack's `.env`,
  `stack.rs` opens a stack, finds its services and defines `INFRA_STACK`,
  `ingress_kind.rs` defines the shared `Kind` enum, `target.rs` picks the
  registered stacks a command acts on (named as words, or every one) and
  resolves `registered_stack`, `address.rs` finds a service by its address
  (`name` or `stack/name`) across registered stacks, `registry.rs` holds
  non-CLI stack creation, nesting checks and cross-stack service lookups,
  `compose.rs` writes `.compose.auto.yml`, holds generated file names, and
  resolves Compose with profile fallback (`resolved_for_backup`),
  `nocow.rs` parses and validates `holo.btrfs.nocow` labels and resolves
  container paths across all mounts (`volumes` binds, named volumes, read-only
  binds, and `tmpfs`) for resolved Compose, uninterpolated templates, and
  `docker inspect`, and
  `view.rs` resolves Compose quietly for backups and exposes backup labels,
  `holo.btrfs.nocow`, and mounts from the resolved configuration.
- `crates/holo-templates`: built-in and community template engine shared by
  `holo-docker` and `holo-update`. `scaffold.rs` is `holo docker new`
  scaffolding and `check_new_name`, with its built-in templates (`dockflare`,
  `caddy` and `autoheal`) in `templates/`, `managed.rs` reads and checks the
  managed files that templates make (the `# holo-template:` header and the
  `# holo-answers:` line), `infra.rs` is the infra stack (the fixed stack
  `infra` for the infra templates: where `new` puts them, one per host, and
  the refusal of `up` outside it), `repos.rs` finds and reads release archives
  of template repositories, `questions/` (`schema.rs` and `prompt.rs`) checks
  `template.toml` and collects answers (for both community templates and
  built-in templates with questions such as `caddy`), `render.rs` fills in
  `[[ ]]` and `[% %]` and enforces rendered `include`, `extends` and
  controller-label guards (with `render_builtin` for built-in templates),
  `template_check.rs` reads a rendered file with Compose for its service
  names, labels and the access it asks for, `template_folder.rs` is
  `holo docker templates check` and `holo docker templates render` (which
  records the reserved local sentinel `holo.local/templates`, rejected by
  `Repos::listed` and `Repos::read`), `community.rs` creates services from
  repository templates in `template_repos` and configures both repository
  templates and built-in templates with questions, and `upgrade.rs` with
  `upgrade_repo.rs` is the template step of `holo update`.
- `crates/holo-docker`: `holo docker` and `holo stack` CLI and deployment
  orchestration, built on `holo-docker-core` and `holo-templates`. `stacks.rs`
  is the `holo stack` registry CLI (`new` creates a stack in `stacks_dir`),
  `mounts.rs` creates bind-mount paths, `nocow.rs` validates `holo.btrfs.nocow`
  and prepares btrfs `nodatacow` (`+C`) directories on `up`, `project.rs` refuses a Compose project
  whose containers come from another folder, `images.rs` removes the images
  that `up` replaced, `ghcr.rs` handles GHCR login, `cleanup.rs` removes the
  link networks and the networks of unregistered stacks that no container
  uses at the end of `up` and `down`, `conventions.rs` checks service layout
  conventions, `labels.rs` writes `.compose.auto.labels.yml` with the `holo.*`
  and autoheal labels, `networks.rs` derives per-stack default, ingress, and
  link network names, checks distinct prefixes and collisions, and writes
  `.compose.auto.networks.yml` for `holo.networks`, `ingress.rs` plans tunnel
  routes (Dockflare labels) and direct routes (`holo.caddy` and
  `caddy_ingress_network` labels) and writes `.compose.auto.ingress.yml`
  (never for containers labelled `holo.ingress.controller: tunnel` or
  `direct`, which `controllers.rs` attaches with `docker network connect`),
  `controllers.rs` discovers ingress controller networks, attaches/detaches
  controller containers, and checks for running controllers, `deploy/`
  (`mod.rs`, `stage.rs`, `prepare.rs`, `checks.rs`) runs the `up`/`down`/`config`
  steps, `git.rs` offers to commit and push repository changes after a
  successful `up` or `down`, `checkout.rs` warns when `new`, `configure`,
  `override`, `config`, `up` or `down` runs in another work tree of a
  registered stack's repository, `ops.rs` is `holo docker ps`, `logs`,
  `restart` and `exec`, `overrides/` (`mod.rs`, `editor.rs`) is
  `holo docker override`, `local_yaml/` (`mod.rs`, `scan.rs`, `scalar.rs`,
  `edit.rs`) edits the `labels` and `environment` of a `compose.local.yml`
  line by line, `dns.rs` creates and deletes the DNS records of direct routes
  during `up` and `down`, `dns_plan.rs` holds its pure decisions (marker, what
  to create, what to delete, the warnings), and `overview.rs` reads stack and
  service files and joins them to one host-wide `docker ps` query for the
  terminal UI.
- `crates/holo-backup`: `holo backup`, `holo restore` and the hidden
  `__helper` entry point (depends on `holo-docker-core` rather than
  `holo-docker`). Backups and restores run on encrypted Restic (`>= 0.18.0`)
  repositories (`<backup_dir>/repo` locally, `rclone:<backup_remote>/<host>/repo`
  remotely). `apps.rs` selects registered apps and reports uncovered mounts.
  `rules.rs` combines `backup.toml`, Compose labels and command-line
  exclusions. `restic.rs` resolves static `restic` (unwrapping `mise` shims),
  transports `RESTIC_PASSWORD` via private `0600` password files, strips
  conflicting `RESTIC_*` env vars, routes locked host-side `TMPDIR` into
  ephemeral subdirectories of `restic-tmp`, coordinates persistent cache use
  and best-effort `restic cache --cleanup --no-size` via `.holo-cache.lock`
  (with `--no-cache` on dry runs and contended/unsafe locks), and wraps
  Restic CLI/JSON commands (including `cat config` repo IDs and
  `check --retry-lock 30s`).
  `repo.rs` selects the active repository from `backup_keep_local`, groups
  snapshots by run/host, matches canonical IDs (`original.unwrap_or(id)`),
  and handles chunker-aligned initialization. `bridge.rs` serves a mode-`0700`
  Unix socket bridging the `--network none` helper container to host-side
  `rclone serve restic --stdio --b2-hard-delete`. `exclude_walk.rs` walks app trees with
  `rules::matcher` and `/proc/self/mountinfo` to emit exact Restic
  `--exclude-file` rules and detect mutable-source raced entries.
  `restic_helper.rs` implements `__helper restic-backup` (dropping to host
  UID/GID with ambient `CAP_DAC_READ_SEARCH` before `exec`ing `restic`) and
  `__helper restic-restore` (running optional btrfs reflink seeding, dry-run
  space checks, `restic restore`, owner/timestamp remapping, and `SIGINT`/`SIGTERM`
  cancellation). `restore_seed.rs` writes the NUL-delimited snapshot-directed
  seed list and seeds a private btrfs restore stage via `FICLONE` reflinks,
  skipping `holo.btrfs.nocow` directories, symlinks, special files, and 0-byte
  files.
  `restore_post.rs` pre-creates verified btrfs `+C` directories, remaps
  owners preserving `security.capability`, mode, and timestamps, and runs
  non-recursive `rmdir` wrapper cleanup. `config_snapshot.rs` stages and
  promotes `kind:config` snapshots (`state:pending` → `restic tag`) and
  restores configuration/stacks. `run/` (`mod.rs`, `backup_run.rs`,
  `maintenance.rs`, `state.rs`, `verify.rs`) orchestrates backup runs,
  write-ahead `prune_pending` flags, cached last-run metadata and
  per-repository verification progress in `backup-state.toml` beside
  `config.toml`, `restic copy` sync, expiry/pruning, and periodic scheduled
  `restic check` verification.
  `snapshot.rs` handles btrfs checks, snapshot creation and cleanup.
  `stops.rs` plans container stop/start order and writes `backup-stopped`.
  `signals.rs` tracks helpers and bridge `rclone` processes, signalling
  `restic` before closing the bridge on `SIGINT`/`SIGTERM`. `proc.rs` runs
  Docker commands in their own process groups. `helper.rs` mounts static
  `holo` and `restic` into `holo-helper:empty`. `extract.rs` swaps restored
  folders and cleans ACLs. `xattr.rs` shares xattr helpers with `nocow/`
  (`mod.rs`, `scan.rs`, `migrate.rs`) for `holo system btrfs nocow`.
  `manifest.rs` holds format 2 `manifest.toml` records and redaction.
  `overview.rs` reads local runs, remote runs (via `--no-lock` summary tags),
  snapshots mtime, and schedule without printing. `inspect.rs` is
  `holo backup show` and `holo backup rm`. `restore.rs` checks and applies
  local, `--remote`, and `--repo` restores. `retention.rs` plans local
  keep-last and remote GFS/keep-last run expiry using `jiff`. `rclone.rs`
  sanitizes `RCLONE_*` env vars and resolves Google Drive chunk settings.
  `remote.rs` implements `holo backup ls`, `upload`, `verify`, and `prune`.
  `table.rs` adds the age after each run name. `schedule.rs` manages the
  systemd user timer. `notify.rs` sends scheduled Pushover summaries.
- `crates/holo-agent`: `holo agent`, the instructions for coding agents.
  `topics/` holds the overview and each topic as Markdown, built into the
  binary. A test in `crates/holo/src/main.rs` parses every `holo …` command
  in them and in the guidance block. Update a topic in the same branch as
  the behaviour it describes. `guidance/` (`mod.rs`, `block.rs` and
  `record.rs`) writes holo's guidance for coding agents (the versioned block
  of `guidance.md` in `AGENTS.md`, and the import lines in `CLAUDE.md` and
  `GEMINI.md`) for `holo agent init`, offers it once after `up` or `down`,
  and refreshes it for `holo update`.
- `crates/holo-sys`: shared OS-level primitives with no dependencies on
  holo's domain crates: `fs.rs` (unique symlink-safe atomic writes, `parent_dir`,
  `sync_dir`, `shell_path`, `existing_prefix`, `existing_prefix_or_dangling`),
  `dir.rs` (directory-relative fd operations keeping owner, mode and ACL),
  `lock.rs` (`FileLock` RAII symlink-safe `0600` advisory locks with exclusive,
  waiting and shared modes), `mountinfo.rs` (`/proc/self/mountinfo` parser),
  `btrfs.rs` (safe Linux `fstatfs` btrfs detection, two-ioctl `FS_NOCOW_FL`
  setting, safe `FICLONE` `reflink_file`, symlink-safe traversal/creation, and
  bounded CoW scanning, with debug-only `HOLO_TEST_BTRFS_NOCOW` in
  `btrfs_fake.rs`),
  `process.rs` (PID-reserving `waitid(NOWAIT)`, process-group signalling,
  `exit_code`, and `CancelHandle` for background probes),
  `signals.rs` (unignored signal filtering and once-only conditional
  default signal registration), and `xdg.rs` (XDG Base Directory path
  resolution for config, data and state homes).
- `crates/holo-log`: how messages look on stderr: the icon of each kind,
  colour on a terminal, and the `step!`, `done!`, `note!` and `detail!`
  macros, plus `write_rows` to align the columns of command results and
  `stdout` / `QuietPipe` so user-facing stdout writes stop quietly on broken
  pipes. `progress.rs` draws the progress line for long steps and writes
  the periodic detail lines when stderr goes to a log.
- `crates/holo-http`: shared HTTP pieces: the transport check, the
  `Secret` type that never prints, and `api_origin` for debug-only test origins.
- `crates/holo-cloudflare`: the Cloudflare API client for the DNS records
  of direct routes. `token.rs` reads `CLOUDFLARE_API_TOKEN` and lists the
  permissions, `client.rs` sends requests and reads every page of a list,
  `zones.rs` finds the zone, and `dns.rs` lists,
  reads, creates and deletes DNS records.
- `crates/holo-release`: reads GitHub releases, follows redirects, parses
  versions and checks asset checksums (`download_verified`), for `holo-update`
  and for the template repositories of `holo-templates`.
- `crates/holo-update`: `holo update` and `holo plugin` (depends on
  `holo-templates` rather than `holo-docker`). `release.rs`
  extracts the binary from its archive, `install.rs` writes
  files atomically, `plugins.rs` reads the managed plugins directory
  (`$XDG_DATA_HOME/holo/plugins/<name>/`, a binary and `release.toml`),
  `update.rs` is `holo update` (holo, then plugins, then templates, with a
  hand-off to the new binary after a self-update), and `plugin_cli.rs` is
  `holo plugin`.
- `crates/holo-system`: `holo system` (depends on `holo-sys`,
  `holo-docker-core`, and `holo-backup`). `btrfs.rs` is `holo system btrfs
  status`, which reads `/sys/fs/btrfs` and the mount table as the user and
  reports the btrfs filesystem that holds `data_dir`. `btrfs_nocow.rs` is
  `holo system btrfs nocow`, which delegates to `holo_backup::run_nocow`.
  `doctor.rs` and `doctor_nocow.rs` implement `holo system doctor`, which runs
  read-only host diagnostic checks including `btrfs_nocow`, `restic`, and
  `RESTIC_PASSWORD` presence.
- `crates/holo-tui`: `holo tui`. It uses `holo-backup` for the Backups view.
  `refresh.rs` reloads configuration and reads the stacks, local backup runs
  and schedule in the background. `backups.rs` keeps the backup rows and
  lists the remote on request. `app.rs`, `input.rs` and `shortcuts.rs` manage
  state, keys, mouse events and selection.
  `palette.rs` reads the CLI tree, and `form.rs` turns field values into
  arguments. `screen.rs`, `services_view.rs` and `backups_view.rs` draw the
  panes, `dialogs.rs` draws the overlays,
  and `theme.rs` holds the styles. `action.rs` chooses where commands run
  and when they need confirmation. `runner.rs` captures pane output,
  `output.rs` cleans and keeps the last 2,000 lines, and `terminal.rs`
  gives interactive commands direct terminal access.
- `openspec/`: OpenSpec root with the `spec-driven` schema (see
  [Specs](#specs)). `specs/<capability>/spec.md` describes the current
  behaviour of each capability: `cli`, `host-preferences`, `stack-selection`,
  `compose-generation`, `stack-deployment`, `service-management`,
  `community-templates`, `service-ingress`, `stack-env`, `updates`, `plugin-registry`,
  `direct-dns`, `backup`, `backup-remote`,
  `backup-schedule`, `restore`, `terminal-ui`, `btrfs-status`, `btrfs-nocow`,
  `system-doctor`, `agent-guide` and `agent-guidance-files`.
  `changes/<name>/` holds a planned change, and `changes/archive/` finished
  ones. `config.yaml` holds the project context and the rules for each
  artifact.
- `docs/` holds the user documentation. `docs/README.md` lists the pages
  and the words holo uses. `docs/SUMMARY.md` lists every page in the site
  sidebar. See [Docs](#docs).
- `book.toml` configures the site that `mise run docs` builds from `docs/`.
  `.github/workflows/pages.yml` deploys it to GitHub Pages.
- `mise.toml`: the developer tasks that CI also runs; `.github/workflows/ci.yml`
  calls them, `.github/workflows/docker.yml` calls `test:docker`, and
  `.github/workflows/mutants.yml` calls `mutants`. `.cargo/mutants.toml` and
  `scripts/mutants.sh` configure and drive two-pass `cargo-mutants` runs.
  `scripts/proptest-diff.py` (tested by `scripts/test_proptest_diff.py`)
  enforces property-test diff coverage, property naming/skip hygiene, and
  reasoned escape hatches; `.githooks/pre-push` runs it locally before push
  once configured with `mise run setup`. `.github/workflows/release.yml` runs on a `v<version>` tag: it
  checks the tag against the workspace version, runs `mise run ci`, and
  publishes the archive and `SHA256SUMS` that `mise run dist` builds. Release
  asset names carry no version, so `holo update` can always fetch `latest`.

Each built-in command is its own crate exposing a clap `Args` type and a
`run` function, and the binary wires them together. Shared concerns live in
their own crate (as `holo-config` does) rather than in the binary. Add a
crate only when a command or a shared concern needs one.

## Principles

- KISS and YAGNI: build what a current command needs. Note future ideas in
  the README roadmap instead of adding speculative abstractions or options.
- DRY: one source of truth per fact (keys in `key.rs`, Compose arguments in
  `compose::command`, task definitions in `mise.toml` and reused by CI).
- SOLID: small modules with one job; commands depend on narrow inputs
  (`&Config`, `&Stack`) rather than global state.
- Libraries return `anyhow::Result` with context; only the binary prints
  errors. A command that continues past a failed item logs that item with
  `error!` and returns a failure at the end. Never panic in non-test code:
  `unwrap`, `expect` and `panic` are linted.
- `unsafe` is forbidden.

## Compatibility

Existing stacks in the flat layout (`<stack>/<service>/compose.yml`) must
keep deploying the same way once their preferences match. Keep these stable, and
change them only with a migration note in `docs/upgrade-notes.md`:

- the stack layout, the `.holo-stack` marker, the `.disabled` marker of a
  service and of a stack root, the per-service `compose.local.yml` override, and include order (byte order by
  path), pinned by the tests in `compose.rs` and `stack.rs`;
- `docker compose` running from the stack root with `[-f compose.yml]
  -f .compose.auto.yml`, so the project name stays the same;
- holo only adding `HOLO_*` variables and the variables the user stored with
  `holo env`, never setting a stack's own variable names otherwise.

Behavior that differs between stacks belongs in a `holo config` preference,
not in hard-coded values.

Every template states in `Template::is_infra` whether it makes a host-wide
service, which goes to the infra stack once per host. A new template must
choose, and only a host-wide controller is an infra template.

Only infra is built in. An app is a template in a community repository, not in
holo. Ingress controllers stay in holo: no template from a repository can have
the name of a built-in one, go to `infra`, or hold the label
`holo.ingress.controller`.

The format of a template repository is a public interface: the asset names, the
keys of `template.toml`, the question types, and the `[[ ]]` and `[% %]`
syntax. Published templates and the files they made must keep working. A
template can only change the text of one Compose file. It never runs code.

`holo update` rewrites managed template files on every host. Any change to a
file in `crates/holo-templates/src/templates/` or its built-in question
definitions in `scaffold.rs` must raise that template's `Template::version`
and update the hash pinned in `template_versions_match_their_text`, or
existing services never get it. The
new version must keep existing services working: their data in `data_dir`,
their `compose.local.yml` overrides, and the names other services use.
In the same way, any change to `crates/holo-agent/src/guidance.md` must
raise `guidance::VERSION` and update the hash pinned in
`guidance_version_matches_its_text`, or `holo update` never refreshes the
block in existing repositories.
A change of the Dockflare template's image must also recheck, against that
version's source, how Dockflare creates, overwrites and deletes its `CNAME` and when it
reconciles, which `dns.rs` relies on for a switch between Caddy and the
tunnel. A change of the Caddy template's image must recheck, against that
version's source, the Docker calls of caddy-docker-proxy against the socket
proxy's allow-list, its label matcher for `CADDY_DOCKER_LABEL_PREFIX`, and
how `CADDY_ADMIN: "off"` loads the configuration. A change of the autoheal
template's digest must recheck the Docker API calls in `docker-entrypoint`
on autoheal's `main` against the socket proxy's allow-list, and how
`DOCKER_SOCK` takes a TCP address. The image names no source revision, and
the repository rebuilds `latest` from `main` every night.
A change of any template image must also recheck that the service's
healthcheck still runs in it: the program it calls, its flags, and the
endpoint it asks. A check that fails in a healthy service makes autoheal
restart that service over and over.

## Specs

`openspec/specs/` describes what holo does today, as observable behaviour:
command output, logs, exit codes, generated files and the `docker` commands
holo runs. The specs follow the code, not the archived designs.

- Plan a new command, option, preference or behaviour change as an OpenSpec
  change (the `openspec-propose` skill, or `openspec new change <name>`),
  then implement it from its tasks.
- If you change behaviour that a spec describes without a planned change,
  update that spec in the same branch.
- Before archiving a change, sync its delta specs into `openspec/specs/`.
- `openspec validate --all --strict` must pass whenever you change
  `openspec/`.

## Docs

`docs/` holds the user documentation. The specs hold the exact behaviour;
a page says what the user does and what they see.

- `mise run docs` builds the site from `docs/`. The `pages.yml` workflow
  deploys it to GitHub Pages.
- Add every page to `docs/SUMMARY.md` in the order shown in `docs/README.md`.
- If you change behaviour that a page describes, update that page in the
  same branch.
- The README keeps what holo is, the example, install, one link for each
  page, the roadmap, development and the license. Put reference text in a
  page, not in the README.
- Migration notes and history go only in `docs/upgrade-notes.md`.
- Write in plain English: short sentences, active voice and present tense.
  Put the condition before the instruction, and use one term for one thing.
- Each page opens with what it helps you do. Then come the tasks, each with
  the command and what you see, then the details, then "If something goes
  wrong".
- Define each term at its first use on a page, or link to "Words holo uses"
  in `docs/README.md`.
- Use documentation values only, such as `example.com` and `192.0.2.0/24`.
- `mise run links` must pass: fix a link when you rename a heading.

## Logging and output

Use `tracing`, with `holo_log`'s macros for each user-visible message:
`step!` for a step that starts, `done!` for a finished one, `note!` for
information or a skipped step, and `detail!` for an item of the list above
it. clippy disallows a plain `info!`. Use `debug!` for commands and
decisions, `trace!` for detail such as exported variables, `warn!` for
recoverable problems. Logs go to stderr. Only command results (such as
`holo docker ls` or `holo config get`) go to stdout. Never log secrets: the
GHCR token travels on stdin, `docker compose config` output, which may
hold resolved secrets, is never printed, and the values of `holo env` appear
only masked (`holo_config::mask`), except in `holo env get`. The GitHub token
goes only to `https://api.github.com`, never on a redirect to another origin,
and no log line or error names a header or a download URL, because those
carry signed query strings. Only debug builds read `HOLO_GITHUB_API`, so a
release binary can't be pointed at another API. In the same way, the
Cloudflare token goes only to `https://api.cloudflare.com`, never on a
redirect, and holo never logs it or a `Location` value. Only debug builds
read `HOLO_CLOUDFLARE_API`. For notifications, Pushover credentials travel in
POST request bodies to `https://api.pushover.net` with no redirects. holo
never logs the credentials or the raw response body. When the API rejects a
request with a non-200 status, holo can log up to 200 characters from its JSON
`errors` strings with the credentials masked. Only debug builds read
`HOLO_PUSHOVER_API`, which accepts a local test server and bypasses proxies.

## Privacy

This repository is intended to be public. Never commit hostnames, IP
addresses, domains, usernames, tokens or other details of a real deployment.
Use documentation values such as `example.com` and `192.0.2.0/24`.

## Checks

Run `mise run setup` once per clone to install the pinned Rust toolchain
(including `llvm-tools`) and configure `core.hooksPath` to `.githooks`.
The `pre-push` hook runs `mise run proptest:diff` before commits leave the
machine.

Before pushing, run the required verification sequence in order:

```sh
mise run check          # fmt, clippy, proptest:audit, doc, docs, typos, links, actionlint
mise run test           # unit, property, integration, and scripts/ enforcement tests
mise run proptest:diff  # LLVM diff-scoped property-test coverage gate (Pass 1 + Pass 2)
mise run proptest       # full workspace property-test suite
mise run mutants        # diff-scoped mutation tests (Pass 1 unit + Pass 2 integration)
mise run ci             # full CI pipeline (check, test, proptest:diff, deny, msrv, build-musl)
```

- `mise run check`: `cargo fmt --check` and `taplo fmt --check`, clippy
  (`-D warnings`, pedantic and cargo groups, and cognitive complexity
  below 10 per function), `mise run proptest:audit` (rejects unprefixed,
  `#[ignore]`d, zero-case, or fake `proptest_*` tests, bare or dangling
  `//noprop`/`//nomutant` annotations, unreasoned `#[mutants::skip]`, and
  unreasoned `.cargo/mutants.toml` entries), rustdoc (`-D warnings`), `typos`,
  `actionlint`, `mise run docs` to build the site and check its sidebar, and
  `mise run links` to check links and headings offline with `lychee`.
- `mise run test`: unit tests, property tests, the enforcement script unit
  tests in `scripts/test_proptest_diff.py`, and the end-to-end tests in
  `crates/holo/tests/cli.rs`, which put fake `docker` and plugin scripts on
  `PATH` and use a temporary `HOLO_CONFIG`, in `crates/holo/tests/images.rs`, which run the image step of
  `holo docker up` against a fake `docker` that models containers and
  tags, in `crates/holo/tests/dns.rs`, which run the DNS records of
  `holo docker up` and `down` against the same kind of fake, and in
  `crates/holo/tests/update.rs`, which run `holo update` and `holo plugin`
  against local servers in place of the GitHub API, in
  `crates/holo/tests/templates.rs`, which run `holo docker templates`, `new`
  and `configure`, and `holo update` against the same kind of server
  (`tests/common/github.rs`) and a fake `docker` that answers
  `compose config`, in
  `crates/holo/tests/system.rs`, which run `holo system btrfs status`
  against a fake sysfs tree and mount table, and in
  `crates/holo/tests/backup.rs`, which run real `restic` and `rclone` binaries
  against a fake Docker that invokes `__helper` directly in a sandbox. A fake
  `btrfs` copies folders, and fake `systemctl`, `systemd-analyze` and
  `loginctl` cover schedules in temporary folders.
  Only debug builds accept `HOLO_TEST_SNAPSHOT=1` to use that fake without a
  btrfs filesystem, `HOLO_TEST_ALLOW_DYNAMIC_HELPER=1` to run the debug
  binary in fake-Docker tests, `HOLO_TEST_FAKE_CONTAINER=1` (with
  `HOLO_TEST_MOUNT_*`) to map container mount points to sandbox paths,
  `HOLO_TEST_RACE_FILE` to deterministically inject a raced file between
  pre-walk and `restic`, and `HOLO_TEST_NOW` to fix UTC run timestamps. Debug
  builds also accept `HOLO_TEST_MOUNTINFO` to read mount data from a fixture,
  `HOLO_TEST_SYSFS` to read sysfs from a folder, `HOLO_TEST_PLACEHOLDER` to
  report inode 2 at one path, `HOLO_TEST_FREE_SPACE` (and optional
  `HOLO_TEST_FS_CAPACITY`) to report fixed free bytes and capacity,
  `HOLO_TEST_CHMOD_SEEDED_FILE` to force a `verifyFile` read failure on one
  seeded file, `HOLO_TEST_RESTORE_PAUSE` (with `HOLO_TEST_RESTORE_PAUSE_READY`)
  to pause `__helper restic-restore` at a named phase for signal tests, and
  `HOLO_TEST_PROGRESS_MS` to change the time between detail lines when stderr
  goes to a log.
  `HOLO_TEST_PROBE_TIMEOUT_MS` overrides the subprocess probe timeout of
  `holo system doctor`. `HOLO_TEST_BTRFS_NOCOW` points to a debug-only state
  file simulating btrfs detection, `FICLONE` reflinks, and per-inode flags
  (`nocow`, `compr`, `nocomp`, `immut`, `append`, `subvol`, `fail_get`,
  `fail_set`, `fail_nocow`, `fail_reflink`) on non-btrfs runners.
  In `.github/workflows/docker.yml`, `HOLO_TEST_REAL_BTRFS_DIR` points to a
  loop-mounted btrfs image, `HOLO_TEST_STATIC_BIN` points to the static musl
  binary, and `HOLO_TEST_RESTIC_BIN`/`HOLO_TEST_RCLONE_BIN` point to the
  verified static backup tools for real-Docker helper tests. The `holo-tui`
  tests use the `ratatui` test backend and shell scripts. They need no terminal
  or Docker.
- `mise run proptest:diff`: hard, diff-scoped property-test coverage gate
  (`scripts/proptest-diff.py`). It fails if any added or modified executable
  production line since the merge base with `origin/main` (or
  `PROPTEST_DIFF_BASE`) is not executed by at least one `proptest_*` test.
  Pass 1 runs the owning crate's property tests under LLVM source-based
  coverage (`-C instrument-coverage`); Pass 2 falls back to transitive
  consuming workspace crates if uncovered lines remain. Files excluded via
  `.cargo/mutants.toml` `exclude_globs` and test-only `#[cfg(...)]` code are
  shared and excluded. Both the local `pre-push` hook and the required `test`
  CI job run this gate.
- `mise run deny`: `cargo deny check`.
- `mise run msrv`: builds on the `rust-version` in `Cargo.toml`, which
  tracks a recent stable release.
- `mise run build-musl`: builds the static release target, which needs
  `musl-tools` for `ring`.

### Property and mutation testing requirements (hard gates)

Adding or updating property tests and killing every surviving or uncovered
mutant in changed production code is mandatory for every Rust production
change—not optional guidance. Both are enforced mechanically in PR CI and
locally:

- **Property-test coverage (`mise run proptest:diff` and `mise run proptest`)**:
  Every added or modified executable production line must be exercised by at
  least one `proptest::proptest!` test whose function name starts with
  `proptest_` and takes bounded generated inputs checking a rule callers rely
  on. Never mark a property test `#[ignore]`, never set `cases: 0`, and never
  use the `proptest_` prefix on a plain non-property unit test. The CI `test`
  job runs both `mise run test` (with `PROPTEST_RNG_SEED` set to the GitHub
  Actions run ID for replay) and `mise run proptest:diff`. Keep a small
  regression test for any real bug a generated case exposes.
- **Mutation coverage (`mise run mutants`)**: `.github/workflows/mutants.yml`
  runs `mise run mutants` on every pull request and fails on any surviving,
  uncovered, or timed-out mutant in changed production code. It uses
  `cargo-mutants --in-diff` (configured in `.cargo/mutants.toml` with the
  debug-less `[profile.mutants]` profile and `error_values` enabled) via
  `scripts/mutants.sh`: Pass 1 runs each affected crate's unit and property
  tests, and Pass 2 re-tests only surviving mutants (`--iterate
  --baseline=skip`) against the mapped integration test binaries in
  `crates/holo/tests/` (using `cargo-nextest` fail-fast for `holo-backup`
  survivors). For mutation testing, the runner sets a fixed seed and a small
  case count and disables shrinking and persistence so artificial failures do
  not become regressions. Run `mise run mutants` locally before pushing Rust
  changes, or `mise run mutants:pkg <crate>` to audit one crate in full.
- **Auditable escape hatches only**: Strictly for non-property-testable
  wiring (for example CLI dispatch or interactive terminal handoff) or
  untestable OS/error paths, annotate the code with `//noprop: <reason>`. An
  inline `//noprop: <reason>` exempts only that single line; to exempt a whole
  statement, block, or function, place `//noprop: <reason>` on its own line
  immediately above the item (with no blank line). For equivalent or genuinely
  untestable mutants, add an entry to `.cargo/mutants.toml` (`exclude_globs`
  or `exclude_re`) with a mandatory `# <reason>` comment directly above or
  inline (or pair `#[mutants::skip]` with an adjacent `//nomutant: <reason>`).
  Bare, empty, or dangling annotations fail `mise run check`,
  `mise run proptest:diff`, and `mise run mutants`.

`.github/workflows/docker.yml` runs `mise run test:docker` against real
daemons: the newest Docker release, once with the classic image store and
once with the containerd one, on every PR, on `main` and weekly. It runs
the ignored tests in `crates/holo/tests/docker_real.rs`, which drive the
`holo` binary with real Compose and a test registry. They change Docker on
the host, so each fails at once unless `HOLO_TEST_REAL_DOCKER=1`, which
only the workflow sets. Never run them on a machine with real containers.
The exceptions are the two tests named `compose_…`: they run only
`docker compose config` in a temporary folder, so they need neither the
variable nor a daemon.
Every name they make starts with `holo-it-<random>`, and they remove only
such names.

Add or update tests with every behavior change. Keep `Cargo.lock` committed.

## Delivery

- `main` is the default branch and the only integration branch. Never commit
  to it directly: every change lands through a pull request into `main` with
  passing CI.
- The repository allows only merge commits (squash and rebase merges are
  disabled) and deletes head branches on merge. A ruleset on `main` enforces
  this: changes land only through a pull request with a merge commit and one
  approval, the eight CI checks (`check`, `test`, `deny`, `msrv`,
  `build-musl`, `docker (classic)`, `docker (containerd)` and `mutants`) must
  pass, and force pushes and deletion are blocked. A push dismisses the earlier
  approvals, so every new commit needs a new approval. Renaming a CI job
  means updating the ruleset.
- CodeRabbit reviews pull requests with the settings in `.coderabbit.yaml`.
  The repository has too few stars for automatic reviews, so ask for one
  with a `@coderabbitai review` comment after each push, and again when
  GitHub dismisses its approval because the merge base changed. CodeRabbit
  approves once every thread it opened is resolved. The ruleset accepts an
  approval from any collaborator other than the author. The owner is the
  only collaborator, so on the owner's PRs the approval comes from
  CodeRabbit. Address or answer each of its findings. Keep its path
  instructions in line with the rules in this file.
- Track work in GitHub issues of this repository. Start each change on a
  short-lived branch from `main`, named `<type>/<issue>-<slug>`, such as
  `fix/12-network-name`. Without an issue, use `<type>/<slug>` and say in the
  PR that there is no issue. Never invent an issue number.
- Commit the scoped change, push the branch and open the PR into `main`.
  When the repository owner is the PR author, enable auto-merge with a merge
  commit and the default message, but only after CodeRabbit has reviewed the
  latest commit and every finding is resolved. The PR then merges once it
  has an approval and the eight checks pass. Never approve a PR yourself,
  and never merge one while a CodeRabbit finding is open.

## Commits and pull requests

Merge commits keep every branch commit in the history of `main`, so write each
commit subject for a reader of the release notes.

- Commit subjects and PR titles use Conventional Commits:
  `<type>(<scope>)[!]: <summary>`.
  - The type is lowercase: `feat`, `fix`, `docs`, `refactor`, `perf`,
    `test`, `build`, `ci`, `chore`, `style` or `revert`. Choose it from the
    change, not from the branch name.
  - The scope is required and lowercase, such as `cli`, `config`, `docker`,
    `stack`, `openspec`, `agents` or `ci`.
  - The summary is a short imperative phrase without a trailing period. Keep
    the whole subject to 72 characters at most.
  - Mark a breaking change with `!` before the colon, and explain its impact
    and migration in a `BREAKING CHANGE:` footer and in
    `docs/upgrade-notes.md`.
- Put the reason in the commit body. Reference only real issues, and keep
  closing keywords such as `Closes #<id>` out of commit messages.
- Keep the default merge commit title (`Merge pull request #<id> from
  <branch>`). Never write a custom one.
- Check each new commit subject and the PR title before you push. Do not
  rewrite or force-push pushed commits without the maintainer's agreement.
- Follow [.github/pull_request_template.md](.github/pull_request_template.md).
  Write the description for a reader who did not see your work, name the
  source and target branches and the issues, and use `Closes #<id>` only for
  issues the PR delivers. Record only checks that actually ran, and keep
  local checks, checks against a real Docker and open acceptance apart.
- If the scope of a PR changes, rewrite its title and description.
