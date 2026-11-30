# Proposal

## Why

Docker restarts a container when it exits, but never because its healthcheck reports `unhealthy`. [autoheal](https://github.com/willfarrell/docker-autoheal) restarts unhealthy containers that carry its label (`autoheal=true` by default, or the label named by `AUTOHEAL_CONTAINER_LABEL`). holo knows nothing about it today, so a user must add the label to each service by hand, and must set up autoheal's access to the Docker socket safely on their own (#37).

## What Changes

- **New preference `autoheal_label`** (`HOLO_AUTOHEAL_LABEL`):
  - It has no default, so autoheal support is off and existing stacks deploy exactly as before.
  - When it is set, its value is the label name: holo gives every service it labels `<value>: "true"`. `holo config set autoheal_label autoheal` matches autoheal's default.
  - The value is checked like a Docker network name, and `all` is refused, because autoheal reads `all` as "watch every container".
- **Turning it on recreates containers.** A new label changes each service's Compose configuration. So the next `holo docker up` of each stack recreates all its containers, and so does unsetting or renaming the label. The README and the template's next steps say so.
- **The label respects the user's choice.** holo adds the label through `compose.auto.labels.yml`, as it does `holo.managed` and `holo.stack`. It adds it only to services that do not set that label themselves. So `holo docker override <service> --label autoheal=false` turns autoheal off for one service. To see each service's own labels, holo lists the services with `docker compose --profile '*' config --format json` in place of `config --services`, only while `autoheal_label` is set.
- **Override of a helper service.** `holo docker override` writes only under the Compose service named after the service directory, so a template's helper service, such as `dockflare-redis`, could be opted out only by hand. A new option `--compose-service <name>` makes the edit flags write under that Compose service in the same `compose.local.yml`: `holo docker override dockflare --compose-service dockflare-redis --label autoheal=false`. It needs an edit flag. A name that the stack does not define fails the check that follows every edit, and holo restores the file, as for any failed edit.
- **New template `autoheal`:** `holo docker new core autoheal --template autoheal` creates two services.
  - **`<name>`** runs autoheal: pinned by digest; non-root (`65534:65534`); read-only; no capabilities; `no-new-privileges`; and without the Docker socket. autoheal publishes no versioned image: its repository rebuilds `latest` from `main` every night, and the image names no source revision. It reads the label name from `HOLO_AUTOHEAL_LABEL`, and stops Compose with a hint while the preference is unset. It reaches Docker through the proxy, over TCP.
  - **`<name>-socket-proxy`** is a `wollomatic/socket-proxy` hardened like the proxies of the Dockflare and Caddy templates. It lets only `<name>` connect, and allows only `GET /containers/json` and `POST /containers/<id>/restart`.
  - Both sit on an internal network with no way out.
  - After `holo docker new`, holo logs the next steps: set `autoheal_label`, then `holo docker up`, and note that autoheal acts only on containers with a healthcheck.
- **Docs.** The README says how to turn autoheal on, how to opt a service or a helper service out, and that only containers with a healthcheck are restarted. holo does not check for healthchecks.

Existing stacks deploy the same way while `autoheal_label` is unset: the same files, the same `docker` commands, and the same labels.

Non-goals:

- Reporting services that have no healthcheck.
- Notifications (`WEBHOOK_URL`, `APPRISE_URL`) or a post-restart script in the template. A user can add them in `compose.local.yml`.
- Changing which containers an autoheal outside holo watches.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `host-preferences`: "Supported keys" adds `autoheal_label`; a new requirement covers its validation.
- `compose-generation`: a new requirement "Autoheal label" covers the label in `compose.auto.labels.yml` and the JSON listing while it is set.
- `service-management`:
  - "Template option" adds `autoheal`;
  - new requirements cover the autoheal template's services, its socket proxy and its next steps;
  - "Set and remove labels and variables" and "Hints that name the service" name `--compose-service`, and a new requirement covers it.

## Impact

- **Code:**
  - `crates/holo-config/src/key.rs`: the new key;
  - `crates/holo-docker/src/labels.rs` and `deploy.rs`: the label, and the listing that reads each service's labels;
  - `crates/holo-docker/src/scaffold.rs` and the new `templates/autoheal.yml`: the template, version 1;
  - `crates/holo-docker/src/lib.rs`: the next steps, and the `--compose-service` argument;
  - `crates/holo-docker/src/overrides.rs`: the Compose service that the edit flags write under.
- **Tests:** unit tests for the key, the labels file and the template, and end-to-end tests in `crates/holo/tests/cli.rs`.
- **Dependencies:** none. The images are `willfarrell/autoheal` (pinned by digest) and `wollomatic/socket-proxy:1.14.0`, which the other templates use.
- **Docs:** README and AGENTS.md. AGENTS.md also gets a rule: a change of the autoheal image must recheck autoheal's Docker API calls against the proxy's allow-list.
- **Issue:** delivers #37.
