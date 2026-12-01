# Upgrade notes


**Template networks.** The private networks of the `dockflare`, `caddy` and
`autoheal` templates are named `holo_<name>_internal`, and for Dockflare
also `holo_<name>_egress`, whatever the stack is called. Before Dockflare 6,
Caddy 4 and autoheal 3, Compose named them after the stack, such as
`base_dockflare_internal`. After `holo update` to these versions, run
`holo docker down <stack>` and then `holo docker up <stack>`;
the routes are down in between. A plain `up` is not enough: Compose keeps the
existing containers, removes their old networks and then cannot start them.
`down` removes the old networks too.

**Adopting a service made before managed files.** A service created with
`--template` by an older holo has no header. These steps replace only its
`compose.yml`:

1. Move your changes from `compose.yml` to `compose.local.yml`, and keep a
   copy of `compose.yml`.
2. Generate the managed file in a scratch stack, with its own config, so that
   no registered stack's names get in the way:

   ```sh
   mkdir -p /tmp/adopt && touch /tmp/adopt/.holo-stack
   export HOLO_CONFIG=/tmp/adopt/config.toml
   holo config set public_domain example.com   # any domain: the file reads it at deploy time
   holo stack add /tmp/adopt --name infra
   holo docker new <name> --template dockflare
   unset HOLO_CONFIG
   ```

3. Copy `/tmp/adopt/<name>/compose.yml` over the service's
   `compose.yml`, then delete `/tmp/adopt`.

`.disabled`, `compose.local.yml`, the service's other files, and its data in
`data_dir` stay as they are. Run `holo docker up <stack>` to deploy
the new file.

**Updating.** A token made for `holo docker access` before this release lacks
`Zone: DNS: Edit`. Add it in the Cloudflare dashboard, or `up` warns on each
run of a stack with direct routes. `holo update` raises the Caddy template to
version 3. Its socket proxy gets a [healthcheck](autoheal.md#healthchecks-of-the-templates),
so the next `holo docker up` recreates the proxy.

#### Updating from template version 4

`holo update` rewrites an unedited version 4 file to version 5. Version 5
adds a [healthcheck](autoheal.md#healthchecks-of-the-templates) to each service, and
starts cloudflared and the socket proxy with the flags the checks need. The
next `holo docker up` recreates all four containers, so every tunnel route
drops for a moment. An override of `command` in `compose.local.yml`
replaces the whole list, so copy the new flags into it.

#### Updating from template version 3

`holo update` rewrites an unedited version 3 file to version 4. Version 4
turns the UI route on and makes it public, behind Dockflare's own login.
What the next `holo docker up` does depends on `compose.local.yml`:

- **No route labels.** The route goes up at `dockflare.<public_domain>` with
  `public-default-bypass`. To keep it off, first run
  `holo docker override dockflare --label dockflare.enable=false`.
- **Only `dockflare.enable: "true"`**, from the steps of version 3 that
  turned the route on by hand. The route moves from `authenticated-default`
  to `public-default-bypass`, so it becomes public. To keep it private, first
  run
  `holo docker override dockflare --label dockflare.access.groups=authenticated-default`.
- **Labels from `holo docker access`.** They set the policy and win over the
  template's, so the route stays as it is.
- **`public_domain` unset.** `holo docker up`, `config` and `down` stop for
  the whole stack until you run `holo config set public_domain <domain>`.

#### Updating from template version 2

`holo update` rewrites an unedited version 2 file to the current version,
so the notes for version 3 above apply too. The next `holo docker up`
recreates Dockflare and cloudflared, so every tunnel route drops for a moment
while cloudflared restarts. Dockflare keeps its data.

Before the first `holo docker up` with version 3, check these cases, which
need a hand-written override or tunnel rule:

- **A tunnel rule to `<name>:5000`.** Version 3 lets cloudflared reach the UI
  even while the route is off, so such a rule starts to work. While version 2
  still runs:
  1. Remove the rule where it comes from, or Dockflare publishes it again: a
     manual rule in Dockflare's UI, or the `dockflare.*` or `holo.ingress`
     labels of a container. Apply a label change with `holo docker up`, so
     the running container loses the labels too.
  2. Wait until Dockflare has dropped the rule after its grace period. Then
     delete any entry left in the tunnel's public hostnames in the Cloudflare
     dashboard, including one made there by hand: no hostname may point to
     `<name>:5000`.

  If you cannot wait, first add the wildcard Access application and make the
  checks of [Reaching the UI through the tunnel](dockflare.md#reaching-the-ui-through-the-tunnel),
  steps 2 and 3, so that Access protects the rule.
- **`network_mode` in an override of `<name>-cloudflared`.** Version 3 lists
  networks for cloudflared, and Compose refuses both together. Remove it.
- **Networks in an override of `<name>-cloudflared`.** Compose merges them
  with the template's, so cloudflared now also joins `default` and
  `<name>_egress`.
- **`dockflare.*` labels in an override of `<name>`.** They merge with the
  template's. With `dockflare.enable: "true"`, indexed routes such as
  `dockflare.0.hostname` now come with the template's route to the UI. A
  singular `dockflare.access.group` loses to the template's
  `dockflare.access.groups`, so set `dockflare.access.groups` instead.
- **`holo.ingress` and `holo.port` in an override of `<name>`**, from the
  advice of version 2. holo now plans no route from them, because the
  template's own `dockflare.*` labels win, but it still puts Dockflare on
  `tunnel_network`. Remove both, and use the UI route above.

### Moving to the flat layout and the infra stack

Before this version, services lived in `core/<name>` and `app/<name>`, and
template services could live in any stack. holo now refuses a stack that
still has a `core/` or `app/` folder, with a hint to move its services. Move
each stack once:

1. In each stack, move every service folder from `core/<name>` or
   `app/<name>` up one level to `<name>`, then remove `core/` and `app/`.
   The stack keeps its Compose project, so its containers stay.
2. Run `holo docker down <stack>` for each stack that holds a Dockflare,
   Caddy or autoheal service. Do this before you move those folders, because
   their containers and networks have fixed names.
3. Run `holo stack new infra`, and move the Dockflare, Caddy and autoheal
   folders into `<stacks_dir>/infra/`. Unregister a stack that is now empty
   with `holo stack rm`.
4. Run `holo update`, which rewrites the template files, then
   `holo docker up`. It starts `infra` first and writes `.holo-stack` into
   the stacks that lack it.

Data in `data_dir`, `compose.local.yml` overrides, container names and
networks stay the same, and no DNS record changes. Compose recreates a
container whose configuration names a path relative to its service folder.
The Dockflare Redis container starts with a new anonymous volume, which
holds only a cache; the old one stays. `docker volume ls -f dangling=true`
lists it among any other unused volumes: remove only that one, with
`docker volume rm <id>`.

**Upgrading to local overrides.** holo now loads any `compose.local.yml` in a
service directory. Before upgrading, rename or remove such files that are not
meant for holo, for example ones kept for local development.
