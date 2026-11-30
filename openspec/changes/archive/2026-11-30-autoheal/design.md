# Design

## Context

- **Labels.** `Deployment::generate` in `crates/holo-docker/src/deploy.rs` writes `compose.auto.yml`, then `label_services`:
  - removes `compose.auto.labels.yml`;
  - lists the services with `docker compose --profile '*' config --services`, falling back to the active ones;
  - has `labels.rs` write `holo.managed` and `holo.stack` for each.

  Compose loads the labels file after `compose.auto.yml`, which includes each service's `compose.yml` and `compose.local.yml`. So a label in the labels file wins over the user's own label with the same name.
- **Preferences.** They live in `crates/holo-config/src/key.rs` and reach `docker` as `HOLO_*` variables.
- **Templates.** They live in `crates/holo-docker/src/templates/`, with `Template` in `scaffold.rs`, a version, and a pinned hash. `holo update` rewrites managed files from them.
- **autoheal** (the image built from `willfarrell/docker-autoheal` `main`):
  - it reads `DOCKER_SOCK`, which may be `tcp://host:port`;
  - every `AUTOHEAL_INTERVAL` it calls `GET /containers/json?filters={"health":["unhealthy"],"label":["<label>=true"]}`, then `POST /containers/<id>/restart?t=<timeout>` for each unhealthy container;
  - it makes no other Docker call;
  - its image's healthcheck is `pgrep -f autoheal`;
  - its numbered tags on Docker Hub are from 2021. Only `latest` is current: the repository's workflow rebuilds it from `main` every night, and the image has no label that names the source revision. The pinned digest was built on 2026-11-30, and its environment matches the `Dockerfile` on `main`.
- **`wollomatic/socket-proxy` 1.14.0** (`handlehttprequest.go`, `config.go`):
  - it refuses a method that has no `-allow<METHOD>` rule;
  - it matches the rule against `URL.Path`, without the query string;
  - it wraps each rule in `^…$`.

See proposal.md for the user's choices: a preference that names the label, a template with a socket proxy, and no healthcheck report.

## Goals / Non-Goals

**Goals:**
- Labels only on request.
- The user's own label always wins.
- A template that gives autoheal no more power than listing containers and restarting them.

**Non-Goals:** see proposal.md.

## Decisions

### 1. The preference

`Key::AutohealLabel` (`autoheal_label`, `HOLO_AUTOHEAL_LABEL`) has no default. `validate` accepts the network-name pattern (`is_simple_name`) and refuses `all`. A Docker label key can hold more characters, but a key that is also a safe YAML key and a safe `label=` filter in autoheal's query is enough.

### 2. The label, without overriding the user

`Deployment` keeps `autoheal_label: Option<String>` from the config.
- **Unset:** `label_services` runs exactly as today (`config --services`).
- **Set:** it lists with `--profile '*' config --format json`, falling back to `config --format json`, through `Cmd::output`, which never shows the output.
  - The labels file was removed first, so the resolved labels of each service are only its own.
  - holo keeps, for each service name, whether its `labels` hold the key `autoheal_label`.

`labels::write` takes the stack, and each service name with a flag: whether to add `<label>: "true"`. It quotes the key and the value as it quotes the others.

Alternative: put the labels file before `compose.auto.yml`, so the user's file wins. Rejected:
- it changes the `-f` order that the Compatibility rules pin;
- holo's `holo.*` labels must keep winning.

Alternative: a second pass after `inspect`, like `compose.auto.ingress.yml`. Rejected: `config` and `down` would also need it, and the listing already resolves everything holo needs.

### 3. The template

`templates/autoheal.yml`, `Template::Autoheal`, version 1. It has the managed header and comments like the other templates.

- **`<name>`:**
  - image `willfarrell/autoheal:latest@sha256:068de6f13cd02e010ca8f06b0d34ef81db2b4ec392475e16433a9bcde6603884`, the manifest list built on 2026-11-30;
  - `user: "65534:65534"`, `read_only: true`, `cap_drop: ["ALL"]`, `no-new-privileges`, no volumes;
  - environment: `AUTOHEAL_CONTAINER_LABEL: "${HOLO_AUTOHEAL_LABEL:?run holo config set autoheal_label autoheal}"` and `DOCKER_SOCK: "tcp://<name>-socket-proxy:2375"`. There is no `TZ`, because the image has no time zone data;
  - `depends_on` the proxy, on `<name>_internal` only.
- **`<name>-socket-proxy`:** as in the Caddy template, with:
  - `-allowfrom=<name>`;
  - `-allowGET=(/v1\.[0-9]+)?/containers/json`;
  - `-allowPOST=(/v1\.[0-9]+)?/containers/[a-zA-Z0-9]+/restart`;
  - no HEAD, ping or events.
- **`<name>_internal`:** `internal: true`. autoheal needs no way out, because notifications are not part of the template.

The proxy lets autoheal restart any container on the host by ID, but do nothing else. That is the least that autoheal can work with.

The next steps go in `lib.rs`, beside those of the other templates. They are a `note!` and numbered `detail!` lines.

### 4. Override of a Compose service

`holo docker override <service> --compose-service <name>` makes the edit flags write under the Compose service `<name>` in the service directory's `compose.local.yml`. Without the option, they write under the service named after the directory, as today.

- `overrides::check` refuses the option without an edit flag, because the editor opens the whole file anyway. It refuses a name outside `[a-zA-Z0-9][a-zA-Z0-9_.-]*`, the Compose service name pattern. Both run before holo selects a stack.
- `Override` keeps the Compose service name, which `local_yaml::apply` gets in place of `Service::name`.
- The log lines name it when it differs from the directory: `set label autoheal of dockflare-redis in core/dockflare`.
- holo does not look up the name. A name that the stack does not define makes a service with no image, so the check after the edit fails, and holo restores the file. The error after the rollback names the Compose service and `--compose-service`.

Alternative: write the label for every service in the directory. Rejected: the user may want autoheal on the main service and off its helper.

Alternative: let `holo docker override dockflare-redis` find the helper by its Compose name. Rejected: the argument names a service directory everywhere else, and a Compose name may repeat across directories.

### 5. Tests

- **`key.rs`:** the key's name, variable, missing default, valid values, and the refusal of `all`, `=` and spaces.
- **`labels.rs`:** rendering with and without the autoheal label, skipping a service that sets it, and quoting.
- **`deploy.rs` or end-to-end in `cli.rs`**, with a fake `docker` that answers `config --format json` with services that do and don't set the label:
  - the labels file;
  - the `config --format json` listing while it is set, and `config --services` while it is unset;
  - the existing `docker.log` sequence stays the same while it is unset.
- **`overrides.rs` and end-to-end in `cli.rs`:** a helper service's label beside the main service's entries, the refusal without an edit flag and of an invalid name, and the rollback for a name the stack does not define.
- **`scaffold.rs`:** the version and hash pin, rendering with a name, and `holo docker new … --template autoheal` end to end, with its next steps.
- **A real `docker compose config`** of the rendered template in a throwaway directory, with `HOLO_AUTOHEAL_LABEL` and `HOLO_DOCKER_GID` set and unset. Also a `config --format json` of a service that writes `labels` as a list (`- autoheal=false`), to confirm that Compose resolves the list to a map that holds only the user's keys. This is read-only.
- **`crates/holo/tests/images.rs`:** a service image declared as `repo:tag@sha256:…`, as the template's is. When an update moves the digest, the step removes the old image, which Docker pulled by digest without a tag. An old image that still has a tag stays, as the "Image pinned by digest" scenario says.

No secret is involved. The JSON listing may hold resolved secrets and goes through `Cmd::output` only, like `inspect`.

## Risks / Trade-offs

- [Setting, unsetting or renaming `autoheal_label` recreates every container on the next `up` of each stack] → This is said in the README and in the next steps. The server check confirms it.
- [A wrong `--compose-service` name adds a service with no image] → The check after the edit fails, and holo restores the file.
- [Nothing has run the template yet: non-root, read-only, over TCP] → The read-only `docker compose config` checks run before the merge. The first real run is the server check, with the maintainer's go-ahead.

- [The `latest` digest pins an image without a version name] → Pinning by digest still fixes the exact image. A template update moves the digest, and AGENTS.md asks to recheck autoheal's API calls against the allow-list with each move.
- [autoheal may restart any unhealthy container that has the label, also of another stack] → That is what the user turns on with the preference. The label decides, and a service can opt out.
- [The JSON listing reads more than the names] → It runs only while the preference is set, and its output is never shown.

## Migration Plan

None. Nothing changes until the user sets `autoheal_label`.
