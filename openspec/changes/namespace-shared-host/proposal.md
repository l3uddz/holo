# Proposal

## Why

Two users on one Docker host can each have their own holo setup, for example on a shared box. This is not the usual setup, but it is a valid one. Today the two setups share Docker names, networks and folders. One setup can then stop, remove or publish the other's containers, delete its DNS records, kill its backup helpers or share its app data (#316). The guard for shared Compose projects (#55) stops some of the damage. It also stops the second setup from running a stack with the same name, and it misses setups whose stack names differ.

## What Changes

- **The `namespace` preference.** It is new, is exported as `HOLO_NAMESPACE`, and has no default. When it is unset, holo keeps every name, path, label and generated file that it uses today.
- **What a namespace changes.** When `namespace` is set to, for example, `bob`, the setup uses its own names:
  - Compose projects: `bob-<folder>`. holo passes `-p` to every `docker compose` command.
  - Networks: the defaults become `bob_holo`, `bob_holo_tunnel` and `bob_holo_direct`.
  - Labels: every managed container gets `holo.namespace: bob`.
- **Explicit preferences.** A preference that is set explicitly always wins over a namespace default.
- **What each user brings.** A setup with a namespace has its own domain, data folder and backup folders. These are requirements, not derived names:
  - `data_dir` must be set explicitly in a setup with a namespace. `holo docker up`, `holo backup create` and `holo restore` refuse while it is still at its default `/opt`.
  - `public_domain` names the user's own domain, so direct DNS records live in the user's own zone.
  - `backup_dir` already defaults to the user's home. `backup_remote` must point at the user's own folder.
  - The docs state all of these. holo checks only `data_dir`, because it can't read another user's settings.
- **What a namespaced setup refuses:**
  - `name:` in a stack's `compose.yml` and `COMPOSE_PROJECT_NAME` in its `.env`, because `-p` would replace them silently.
  - The infra stack and the infra templates, because only one setup on a host can run Dockflare, Caddy and autoheal. That setup is the one without a namespace.
  - Tunnel or direct routes of a kind when no controller of that kind runs on this setup's own network. Otherwise another setup's Dockflare or Caddy would read the labels and publish them.
  - A stack whose containers still run under its old project name after the namespace changed. The error names the migration steps.
- **What every setup checks:**
  - `holo docker up` refuses a stack when a container that holo manages comes from a folder outside this setup's registered stacks and has the same namespace (both unset counts as the same). The error names `holo config set namespace <name>`.
  - `holo docker access` runs the project folder check before it stops a service.
  - Backups and restores label each helper with the user's UID, and kill only their own stale helpers.
- **The TUI** shows only containers of this setup's namespace.

## Non-goals

- Isolation against a hostile user. Every user of the Docker socket can do anything with it. This change prevents accidents only.
- Ingress for a namespaced setup through another setup's infra, and more than one infra stack on a host.
- Moving an existing setup's projects, volumes or app data for the user. The migration is a documented sequence of commands.
- A lock across setups that closes the race between two first `up` commands at the same moment.
- Guards for explicit preferences that point two setups at the same folder, network, domain or backup remote.
- Changes to the direct DNS record marker or the backup host name. Each user's own domain and backup folders keep these apart.

## Capabilities

### New Capabilities

- `shared-host`: One holo setup on a Docker host that other setups share. It covers the namespace, the names derived from it, and the checks that keep setups from changing each other's containers, routes, records and data.

### Modified Capabilities

- `host-preferences`: the key `namespace` joins the supported keys, its validation, and the keys whose defaults depend on it.
- `stack-deployment`: `up` runs one more `docker ps` for the setup check, before the network step.
- `backup`: helpers carry the owner's UID, and the sweep kills only the user's own stale helpers.

## Impact

- **Preferences:** adds `namespace` / `HOLO_NAMESPACE`. The defaults of `docker_network`, `tunnel_network` and `direct_network` depend on it. With a namespace, `data_dir` must be set explicitly.
- **Generated files:** `.compose.auto.labels.yml` gets `holo.namespace` only when a namespace is set.
- **Docker commands:**
  - `docker compose` gets `-p <namespace>-<folder>` only when a namespace is set.
  - `up` runs one more `docker ps -a` for each stack.
  - The backup helper `docker run` gets `--label holo.helper.uid=<uid>`.
- **Crates:**
  - `holo-config`: `key.rs` and `lib.rs`.
  - `holo-docker`: `compose.rs`, `stack.rs`, `project.rs`, `labels.rs`, `deploy.rs`, `ingress.rs`, `infra.rs`, `scaffold.rs`, `access.rs` and `overview.rs`.
  - `holo-backup`: `helper.rs`, and the `data_dir` check before a backup or restore.
- **Existing stacks:** with no namespace set, they deploy as before, with the same project names, networks, paths, labels and generated files. The new setup check refuses `up` only when containers that holo manages come from a folder that no registered stack of this setup holds, such as another user's stack, or a stack that was unregistered while its containers still run. `docs/upgrade-notes.md` explains this, together with a stale helper from an older holo, which the sweep now leaves alone.
- **Docs:**
  - A new "Shared hosts" section in `docs/configuration.md`, with the migration steps.
  - Updates to `docs/stacks.md`, `docs/routes.md`, `docs/backup.md` and `docs/upgrade-notes.md`.
