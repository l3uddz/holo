# Design

## Context

See proposal.md for the problem. Today:

- **Compose projects.** `docker compose` runs from the stack folder without `-p`, so Compose names the project after the folder unless `name:` or `COMPOSE_PROJECT_NAME` sets it. `project.rs` refuses a project whose containers come from another folder (#55).
- **Preferences.** `data_dir` (`/opt`), `docker_network` (`holo`), `tunnel_network` (`holo_tunnel`) and `direct_network` (`holo_direct`) are preferences with static defaults in `key.rs`.
- **Host-wide queries.** Several things see the containers of every setup on the host:
  - `stop_service` in `deploy.rs`, used by `holo docker access`, filters by project and service labels only.
  - `helper::sweep` kills every `holo.helper=1` container.
  - `overview.rs` lists every `holo.managed=true` container and joins them by the `holo.stack` label.
- **Infra.** The infra templates use fixed container names and Caddy binds ports 80 and 443. Dockflare and caddy-docker-proxy read the labels of every container on the host. caddy-docker-proxy merges labels even of containers that are not on its ingress network, and only finds no upstream for them.
- **DNS.** The direct DNS marker is `holo: stack=<stack folder> service=<service>`.
- **Already safe:**
  - `images.rs` removes images without force and protects images that any container mounts.
  - The config and backup locks, the helper container names (which hold the PID) and the systemd timer are per user.

Every user of the Docker socket can do anything with it. This design guards against accidents, not attacks.

## Goals / Non-Goals

**Goals:**

- One preference lets a second setup run on a shared host without collisions in any of these: Compose projects, networks and `.internal` aliases, app data, labels, routes, DNS records, backup helpers, backup runs, and the TUI.
- With no namespace, generated files and `docker compose` arguments stay byte for byte the same. The new commands are only read-only listings: one more `docker ps` in `up`, and a label on the backup helper.
- If two setups both leave the namespace unset, the remaining collision becomes a refusal before `up` changes Docker.

**Non-Goals:**

- Isolation from a hostile socket user.
- Ingress for a namespaced setup through another setup's infra.
- A lock across setups. Two first `up` commands racing at the same moment are out of scope, like other guards against changes made during a run.
- Guards for explicit preferences that point two setups at the same folder or network.

## Decisions

### D1. One `namespace` key, which derives other defaults

`holo-config/src/key.rs` gets `Key::Namespace`. It has no default and is exported as `HOLO_NAMESPACE`. A value is 1 to 32 characters of `a-z`, `0-9` and `-`, and starts and ends with a letter or digit. That makes it a lowercase DNS label, valid in Compose project names, network names, folder names and DNS record comments.

`Config::load_from` in `lib.rs` computes the derived defaults, in the same way that it already computes the HOME-based defaults of `stacks_dir` and `backup_dir`:

| key | no namespace | namespace `bob` |
|---|---|---|
| `data_dir` | `/opt` | `/opt/.holo-bob` |
| `docker_network` | `holo` | `bob_holo` |
| `tunnel_network` | `holo_tunnel` | `bob_holo_tunnel` |
| `direct_network` | `holo_direct` | `bob_holo_direct` |

An explicit value from the file or the environment wins. `holo config list` shows a derived value with the source `default`.

**Why `/opt/.holo-<ns>`:** app names cannot start with `.` (`apps.rs` `name_error`), and the backup report of unregistered folders skips hidden folders. So the folder can never be an app folder of a setup that uses `/opt`, and the other setup's backups and restores never touch it. A plain `/opt/bob` would collide with an app named `bob`.

*Alternative:* add only a project prefix, and let the user set the other keys too. This was rejected, because one forgotten key makes a silent collision.

*Alternative:* take the namespace from the login user. The user rejected this in #316.

### D2. Compose project name

`compose.rs` `command_with_files` is the one place that builds `docker compose` arguments. With a namespace, it adds `-p <namespace>-<folder project>` right after `compose`. The folder project is the name that Compose derives from the folder (`project::folder_project`). `Stack::open` takes the namespace, so deploy, view, listing, access and the backup view all build the same name.

`-p` overrides `name:` and `COMPOSE_PROJECT_NAME`. A namespaced setup therefore refuses a stack in two cases, before it runs any Docker command for that stack:

- its base `compose.yml` has a top-level `name:`;
- its `.env` sets `COMPOSE_PROJECT_NAME`, which `dotenv.rs` reads.

The error says to remove the setting. A warning on every command would only be noise, and silently replacing the name would hide a different project.

### D3. Infra belongs to the setup without a namespace

The infra templates have fixed container names and host ports. So in a namespaced setup, holo refuses:

- `holo docker new` for an infra template;
- `holo stack` commands that register the `infra` stack;
- `holo docker up` of the `infra` stack.

The error says that the host's setup without a namespace runs the infra stack. This keeps D2 simple, because no infra stack ever gets `-p`. It also means a namespaced setup never runs a Dockflare or Caddy that could publish another setup's labels.

### D4. Labels

`labels.rs` adds `holo.namespace: <namespace>` to each managed service only when a namespace is set. With no namespace, the file stays byte for byte the same, so existing containers are not recreated.

### D5. Backup helpers carry the user's UID

Every helper `docker run` gets `--label holo.helper.uid=<uid>`. holo takes the UID from `std::fs::metadata("/proc/self")`, with no `unsafe` code. `helper::sweep` lists `holo.helper=1` containers with this label, and kills only those with the user's own UID.

A helper without the label comes from an older holo or from another user. The sweep leaves it running and notes it once. The UID identifies a user even when two setups both leave the namespace unset, which a namespace label cannot do.

### D6. Checks before `up` changes Docker

All of these live in `holo-docker/src/project.rs`. Each one is a single Docker query plus a pure decision, and the decision is unit-tested apart from the query, as `another_folder` already is.

**One listing serves both new checks:**

```
docker ps -a --no-trunc --filter label=holo.managed=true \
  --format '{{.ID}}\t{{.Label "com.docker.compose.project"}}\t{{.Label "com.docker.compose.oneoff"}}\t{{.Label "holo.namespace"}}\t{{.Label "com.docker.compose.project.working_dir"}}'
```

The folder is the last field, so a tab inside it doesn't break the parsing. The listing runs after the existing project folder check and before `docker network ls`. A failed listing fails `up`.

1. **Setup check (every setup).** The check refuses when one of the listed containers meets all of these conditions:
   - its folder label resolves to a folder outside every registered stack of this setup;
   - its namespace label equals this setup's namespace, where both being empty counts as equal.

   The check ignores containers with a missing label or a folder that no longer exists. An unreadable folder counts as another setup's, as `another_folder` already decides. The error names the folder and the fix `holo config set namespace <name>`. It also says that a stack unregistered while its containers still run trips the check, and how to clean it up (`docker compose -p <project> down`).

   This catches two setups that both leave the namespace unset, whatever their stack names. Such setups share the `holo` network, its `.internal` aliases and `/opt`. The existing project check only catches them when their stack names are the same.

2. **Old project check (namespaced setups only).** The check refuses when a listed container meets all of these conditions:
   - its folder label resolves to this stack's root;
   - its project is not the effective project;
   - it is not a one-off.

   holo resolves both paths in Rust, so a folder reached through a link still matches. The error names:
   - the old project;
   - the steps: unset the namespace, `holo docker down <stack>`, set the namespace again, move the app data and named volumes, then `holo docker up <stack>`;
   - that named volumes belong to the old project name.

3. **Route controllers (namespaced setups only).** This check runs before holo writes the ingress file. It applies when a stack wires tunnel or direct routes and does not define the controller of that kind itself. holo then runs:

   ```
   docker ps --filter label=holo.ingress.controller=<kind> --filter status=running --format '{{.Networks}}'
   ```

   It compares each comma-separated network name exactly with this setup's network of that kind. The `network=` filter of `docker ps` matches substrings, so it is not used. If no controller is on this setup's network, holo refuses the stack before any change, and names the services and the kind.

   A skipped route would leave a service that looks published. Refusing whatever the other setup runs also removes the timing case, where the other Dockflare is stopped during this `up` and publishes the labels when it starts again.

`holo docker access` also runs the existing project folder check before `stop_service`, with the same refusal as `down`.

*Rejected:* a check that compares bind-mount sources with the mounts of other projects. It would refuse normal single-user setups that share a read-only library, or one container that binds all of `/opt`. It would also miss hardcoded paths. The setup check and the separate `data_dir` cover the real collision.

*Rejected:* the old project check for setups without a namespace, and exact `working_dir=` filters. Both could refuse folders that hold hand-run projects or nested stacks.

### D7. DNS record marker

`dns_plan.rs` builds the marker `holo: ns=<namespace> stack=<stack> service=<service>` when a namespace is set, and keeps `holo: stack=<stack> service=<service>` otherwise. A namespaced setup never owns a record with the legacy marker, so it never deletes another setup's records. The existing 100-character limit still applies.

### D8. TUI

`overview.rs` keeps the `holo.stack` join. With a namespace, it adds `--filter label=holo.namespace=<ns>`. Without one, it also prints the `holo.namespace` label and drops rows that carry it.

### D9. Backup host name

`manifest::host_name` returns `<system host name>-<namespace>` when `hostname` is unset and a namespace is set. The remote host folder and retention follow the host name. Setups that point `backup_remote` at the same folder therefore never expire each other's runs. An explicit `hostname` wins. The timer reads the config on every run, so no new `holo backup schedule` is needed.

### D10. Code owners

- **`holo-config`:** `key.rs` (key, validation, `ALL`), and `lib.rs` (derived defaults and the namespace accessor).
- **`holo-docker`:**
  - Compose and stacks: `compose.rs` (`-p`), `stack.rs` (the namespace, and the `name:` and `COMPOSE_PROJECT_NAME` refusal), `project.rs` (D6 checks 1 to 3 and their parsing), `deploy.rs` (order).
  - Labels and routes: `labels.rs` (D4), `ingress.rs` (which kinds a stack routes and whether it defines a controller).
  - Infra: `infra.rs`, `scaffold.rs` and `stacks.rs` (D3).
  - Other commands: `access.rs` (the check before stop), `dns_plan.rs` (D7), `overview.rs` (D8).
- **`holo-backup`:** `helper.rs` (D5), `manifest.rs` (D9).

No secrets are involved: the checks read labels, network names and paths only.

## Risks / Trade-offs

- **[Risk] The setup check refuses a single-user setup whose stack was unregistered while its containers still run.** → The error explains this and gives the cleanup command. `docs/upgrade-notes.md` mentions it.
- **[Risk] A stale helper from an older holo is no longer swept.** → The sweep notes it, and the docs give the `docker kill` command. This happens once at most, after an upgrade during an interrupted backup.
- **[Trade-off] A namespaced setup has no ingress unless it runs its own labelled controller on its own network.** → This is documented. D6 check 3 makes sure it can't publish by accident.
- **[Risk] autoheal of the setup without a namespace restarts labelled containers of every setup.** → `autoheal_label` has no default. The docs say to leave it unset in a namespaced setup.
- **[Risk] Old holo versions on the same host still see and sweep the other setup.** → The docs say that every setup on a shared host needs this version.

## Migration Plan

- **Existing setups with no namespace:** no action. The only new refusal is the setup check, which fires when containers come from a folder outside this setup's registered stacks.
- **Moving a setup to a namespace:**
  1. `holo docker down` for every stack.
  2. `holo config set namespace <name>`.
  3. Move the app data from `/opt/<service>` to `/opt/.holo-<name>/<service>`, or set `data_dir`.
  4. Copy named volumes to the new project's volumes, if the stacks use any.
  5. `holo docker up`.

  Earlier backup runs stay under the old host name. To restore from them, run `holo backup download <run> --host <old host>`, then restore that run. Direct DNS records with the old marker are left in place, and holo warns about them as foreign records. The docs say to delete them in Cloudflare.
- **Rollback:** the same steps in reverse order.
