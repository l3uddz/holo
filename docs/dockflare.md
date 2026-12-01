# Dockflare

### Dockflare: `holo docker new --template dockflare`

The `dockflare` template sets up everything that serves tunnel routes, as one
service with four containers:

- **Dockflare** in external mode: it turns the routes' labels into a
  Cloudflare tunnel configuration, and starts no containers itself. Its data,
  including its encrypted configuration and the key for it, lives in
  `${HOLO_DATA_DIR}/<name>`, so a backup of `data_dir` covers it.
- **Redis**, a cache for Dockflare that saves nothing.
- **A Docker socket proxy**
  ([wollomatic/socket-proxy](https://github.com/wollomatic/socket-proxy)).
  It lets only Dockflare connect, and allows only ping, version, events, the
  container list and container inspect. Every other request is refused,
  including container logs, file archives and every write.
- **cloudflared**, which runs the tunnel and carries the
  [controller label](routes.md#tunnel-controllers).

Redis and the proxy sit on a network with no route outside the host.
Dockflare shares no network with the services on `docker_network` or
`tunnel_network`. Only these reach its web UI: cloudflared, for the
[UI route](#reaching-the-ui-through-the-tunnel); Redis and the socket proxy,
on their internal network; and the host itself at `127.0.0.1:5000`,
including containers that use the host's network.

Setup:

1. In the Cloudflare dashboard, create a tunnel (Zero Trust > Networks >
   Tunnels, connector type cloudflared). Keep its token and its tunnel ID.
2. Set the domain, create the service, and store both values. `holo env set`
   asks for each one without echoing it:

   ```sh
   holo config set public_domain example.com
   holo docker new dockflare --template dockflare
   holo env set TUNNEL_TOKEN
   holo env set TUNNEL_ID
   ```

3. Make `${HOLO_DATA_DIR}/dockflare` owned by `uid`:`gid`. holo creates a
   missing directory as the user who runs holo, and never changes an owner.
   So after a deploy with `sudo`, or a restore, run
   `chown -R <uid>:<gid> <data_dir>/dockflare`. Otherwise Dockflare cannot
   save its configuration.
4. Run `holo docker up`. The wizard's port is host-only on Docker Engine
   28.0.0 or newer; see the Limits below for older engines.
5. Finish the setup wizard right away. Whoever reaches it first sets up
   Dockflare, and you type your Cloudflare API token into it. The wizard
   listens on `127.0.0.1:5000` on the host only. From another machine, use
   `ssh -L 5000:127.0.0.1:5000 <host>` and open `http://127.0.0.1:5000`.
   Once the wizard has your Cloudflare API token, Dockflare publishes the UI
   at `https://dockflare.example.com`, behind its own login
   ([the UI route](#reaching-the-ui-through-the-tunnel)).

**The domain is required.** Dockflare publishes routes under
`public_domain`, its own UI among them. `holo docker new --template
dockflare` refuses to create the service until `public_domain` is set. If
you unset it later, `holo docker up`, `config` and `down` stop at the infra
stack, with a hint that names `holo config set public_domain`.

**The variables are required.** Until `TUNNEL_TOKEN` and `TUNNEL_ID` are both
stored, `holo docker up`, `config` and `down` stop at the infra stack, with
a hint that names `holo env set`. If you remove one later, for example while
replacing a token, `down` stops too. To recover, store any value again with
`holo env set`, then run `holo docker down infra`.

Limits:

- The template publishes the UI on `127.0.0.1` only. Docker Engine before
  28.0.0 can still let other hosts on the same Layer 2 network reach a port
  published on `127.0.0.1`. Use Docker Engine 28.0.0 or newer, or block such
  traffic with the host's firewall.
- `holo docker new` checks only the service name against other registered
  stacks, not `<name>-redis`, `<name>-socket-proxy` and `<name>-cloudflared`.
- The tunnel token is in cloudflared's environment. Anyone who can run
  `docker inspect` on the host can read it, and so can Dockflare, through the
  proxy's inspect calls.
- The socket proxy runs as `65534` with the socket's group, [`docker_gid`](configuration.md#host-preferences-holo-config), which holo
  detects on a usual rootful host. Where it cannot, Compose stops with
  `run holo config set docker_gid <gid>`. A service created before this
  change keeps `user: "0:0"` until you edit it.
- The image tags are pinned. A newer holo that updates them updates the
  template's version too, and `holo update` rewrites the service file. To use
  other tags before that, set `image:` in `compose.local.yml`.

#### Access groups

A route names its Access group by its ID in Dockflare, such as
`authenticated-default`. If Dockflare cannot find that group, or a call to
Cloudflare's Access API fails, Dockflare still publishes the route, but
without Access, so anyone can reach it. That holds for the built-in groups
too: Dockflare creates `authenticated-default` only when it can read your
account's email and the one-time PIN login is set up. Before a private route
uses a group, check in Dockflare's UI that the group exists and admits the
right people. A group in Dockflare's UI still does not prove that Cloudflare
protects the route, because Dockflare keeps the group even when the API call
for the route fails. So open the route in a private browser window, and
expect the Cloudflare Access login.

#### Reaching the UI through the tunnel

After the setup wizard, this is the way to reach Dockflare's UI. The
template turns on a route for it at `<name>.<public_domain>`, such as
`dockflare.example.com`. The route uses the Access group
`public-default-bypass`, so anyone can reach Dockflare's own login page,
and only Dockflare's username and password protect the UI. Nothing else is
needed.

To make the route private, put it behind Cloudflare Access.
`holo docker access` does that through the Cloudflare API, and then checks
that Cloudflare asks for a login:

```sh
holo env set CLOUDFLARE_API_TOKEN
holo docker access dockflare --email me@example.com
```

**The token.** Create a Cloudflare API token (My Profile > API Tokens) for
the account of your zone, with these permissions:

- `Zone: Zone: Read`
- `Zone: DNS: Edit`, for the [DNS records](caddy.md#dns-records) of direct routes;
  `holo docker access` does not need it
- `Zone: Access: Apps and Policies: Read`
- `Account: Access: Apps and Policies: Edit`
- `Account: Access: Organizations, Identity Providers, and Groups: Read`

holo reads `CLOUDFLARE_API_TOKEN` from its environment first, then from
`holo env`. It sends the token only to `https://api.cloudflare.com`. Like
every `holo env` variable, the token is also passed to `docker` and to
plugins. This is a different token from the one you type into Dockflare's
setup wizard.

**Options.**

- `--email <address>` (required, repeatable): who may log in.
- `--login <name>` (repeatable): the login method to offer, by its name or
  type in Cloudflare Zero Trust, such as `google` or `github`. Without it,
  holo offers every login method of the account. Add login methods in
  Cloudflare Zero Trust first.
- `--group <id>`: take the route's policy from a Dockflare access group
  that you made in Dockflare's UI, so Dockflare shows the group's name for
  the route; see [Using a Dockflare access group](#using-a-dockflare-access-group).
  The group sets the login methods, so it cannot be used with `--login`.
- `--check`: run only the checks below and change nothing. When the route
  is on, it also checks the login and logs `verified`; otherwise it logs
  `not verified`. Run it again after a Dockflare image update.
- `--yes`: make every change without asking. Without it, holo asks before
  each change, and needs a terminal.

**What it does.**

1. It checks, and changes nothing yet:
   - the service is an enabled, unedited service from the Dockflare
     template, and its `compose.local.yml` sets no other `dockflare.*`
     label;
   - `public_domain` is set, and the zone that holds the hostname is
     `public_domain` or one of its parents. holo logs the zone's name and
     ID, and the account ID;
   - the token is active, and the account has Cloudflare Zero Trust and at
     least one login method;
   - every Access application of the account and the zone that covers the
     hostname is safe. holo stops at an application that covers a path,
     uses another wildcard, is not self-hosted, makes a path public,
     bypasses Access for preflight requests, lets a WARP session count as a
     login, or admits anyone other than the given emails.
2. It logs its plan. If there is no Access application for
   `*.<public_domain>`, it asks to create one that admits only the given
   emails. This is the backstop: Cloudflare then asks for a login on every
   first-level subdomain of `public_domain` that has no Access application
   of its own, whatever Dockflare does. **This changes access for your other
   subdomains too:** one without its own application now asks for a login.
   A route with its own application, such as a public route with
   `public-default-bypass`, keeps that one. An existing backstop must
   already admit only the given emails.
3. It asks to write the route's labels into the service's
   `compose.local.yml` and deploy the stack. The labels turn the route on
   and give Dockflare a policy that allows only the given emails, so those
   addresses are stored in that file. With `--group`, the labels name the
   group instead, and no address is stored. Before the deployment, holo checks the
   resolved Compose configuration: the route's labels are exact, no other
   service routes to the UI, and port 5000 is published on `127.0.0.1`
   only.
4. It deploys as `holo docker up` does, then checks for up to 3 minutes
   that `https://<hostname>/` redirects to your Cloudflare Access login, and
   for up to 2 minutes that Dockflare's Access application for the hostname
   admits only the given emails through the chosen login methods.

If any step after the deployment started fails, holo stops the Dockflare
container, puts `compose.local.yml` back as it was (unless something else
changed it during the run), and says what it confirmed. If it cannot
confirm the stop, it says so; then run `docker stop dockflare`.

Running it again is safe: it leaves labels that are already set, reuses a
safe backstop, and checks everything again.

**Before you run it:**

- The token must see every zone and every Access application of the
  account. holo can only judge what the token shows it.
- Nobody else should change Access applications, or the stack's Compose
  files, while it runs. holo resolves the configuration again after the
  deployment, and stops the UI if it changed.
- With `--group`, nobody should edit that group in Dockflare's UI while it
  runs. holo reads the group again while it waits, and stops the UI if it
  changed.
- An Access application that already covers `dockflare.example.com` exactly
  must already be what holo would make. Otherwise holo stops and asks you
  to delete it first. The one exception is Dockflare's own application,
  `DockFlare-dockflare.example.com`, such as the public one of the
  template's route: Dockflare replaces its policies from the new labels, so
  holo deploys and then waits, within the times above, until the route asks
  for the Access login and the application admits only the given emails.
- Never turn off Dockflare's own password login (see the security notes).

**Doing it by hand.** Without the command:

1. In Cloudflare Zero Trust (Access > Applications), add a self-hosted
   application for `*.example.com` that admits only you. This is the
   backstop described above. The wildcard covers one level only, so
   `dockflare.example.com` but not `a.b.example.com`. Do not give Dockflare
   a wildcard route for `*.example.com`, because Dockflare would then take
   over this application.
2. In the same list, check that no other application covers
   `dockflare.example.com` or one of its paths. A more specific application
   wins over the wildcard, so one that bypasses Access would open the UI.
3. In Dockflare's UI, check that the Access group `authenticated-default`
   exists and admits your email address.
4. Give the route that group:

   ```sh
   holo docker override dockflare --label dockflare.access.groups=authenticated-default
   holo docker up
   ```

5. Open `https://dockflare.example.com` in a private browser window. You must
   get the Cloudflare Access login first, and the Dockflare UI only after you
   log in. If you get the Dockflare UI without a login, stop the route at
   once (below).

**Single sign-on.** To log in through an identity provider such as GitHub or
Google, add the provider in Cloudflare Zero Trust, then pass it with
`--login`, for example
`holo docker access dockflare --email me@example.com --login github`. The
route does not use `dockflare_private_group`, so changing that preference
never changes who reaches Dockflare's UI.

**Turning it off.** Run
`holo docker override dockflare --label dockflare.enable=false` and
`holo docker up`. Dockflare removes the route only after its grace period,
which the setup wizard sets (8 hours unless you change it). Until then the
route stays up, with its Access application.

**Stopping the route at once**, for example after a failed check. Rely on
Cloudflare Access, not on Dockflare: deleting the route in Dockflare's UI
does not remove it from the tunnel in external mode, and a restarted
Dockflare can publish a rule again from its saved state until its grace
period ends.

1. Run `docker stop dockflare`. While Dockflare is stopped, the route reaches
   nothing. Your other routes keep working, because the tunnel's
   configuration lives in Cloudflare. Leave Dockflare stopped until step 3 is
   done.
2. Turn the label off with
   `holo docker override dockflare --label dockflare.enable=false`.
3. In Cloudflare Zero Trust (Access > Applications), make sure that
   `dockflare.example.com` asks for a login: find the application that covers
   it or one of its paths, and fix or delete one that bypasses Access or
   admits too many people, so the wildcard backstop applies. Then delete `dockflare.example.com` from the tunnel's public
   hostnames, and its DNS record if one is left.
4. Run `holo docker up`. Dockflare may publish the rule again until its grace
   period ends, but Access now protects it. Check in a private window that
   `https://dockflare.example.com` gives the Access login or no page at all,
   never the Dockflare UI. If it does give the UI, stop Dockflare again, and
   repeat step 3.

holo plans nothing for this route: Dockflare reads the labels on its own
container. So holo logs no route for it, adds no `holo.ingress.hostname`
label, and never puts Dockflare on `tunnel_network`. Do not add
`holo.ingress` to the Dockflare service.

**Security notes:**

- Never turn off Dockflare's own password login. On the template's public
  route it is the only protection, and behind Access it is the second
  layer. The UI holds your Cloudflare API token, and it can read
  every container's environment through the socket proxy.
- Keep the wildcard Access application for `*.example.com`. It is the
  backstop for any route that ends up without its own Access application. Dockflare's
  README calls these zone-level defaults.
- Give the Cloudflare API token only the permissions that
  [Dockflare's README](https://github.com/ChrispyBacon-dev/DockFlare/blob/v3.1.6/README.MD)
  lists for version 3.1.6: `Account:Cloudflare Tunnel:Write`,
  `Account:Account Settings:Read`, `Account:Access: Apps and Policies:Write`,
  `Account:Access: Organizations, Identity Providers, and Groups:Write`,
  `Account:Access: Service Tokens:Write`, `Zone:Zone:Read` and
  `Zone:DNS:Write`. Its optional email features need more.
- A hostname used before can bring back an old route. The setup wizard
  starts again whenever the data directory is empty, but routes and Access
  applications live in Cloudflare. Before you reuse a tunnel with an empty
  data directory, delete the old `dockflare.example.com` hostname from the
  tunnel, and its Access application.

#### Using a Dockflare access group

Dockflare's list of rules shows a route's policy by its group name, such as
"Authenticated SSO", only when the route uses an access group. With the
custom policy that `holo docker access` writes by default, it shows
"Custom". To show a group instead:

1. In Dockflare's UI (Access Policies, Create New Group), make a group with
   your email addresses and, if you want, login methods. Note its group ID,
   such as `sso`.
2. Run `holo docker access dockflare --email me@example.com --group sso`.
   Give the same emails as the group: holo checks the group against them.

holo then works as above, with these differences:

- **It reads the group from Dockflare's own state**, read-only, before it
  changes anything: `state.json` in the service's data directory
  (`<data_dir>/dockflare`), which Dockflare writes when you finish its setup
  wizard. It reads only that group and Dockflare's rule for the route. It
  stops if the group allows anyone other than exactly the given emails, has
  a rule other than email addresses and login methods, or requires two login
  methods in one policy (nobody could log in). It also stops if the route's
  policy was set in Dockflare's UI, which makes Dockflare ignore the labels,
  or if Dockflare's rule names an Access application that does not cover the
  route.
- **The login methods come from the group.** A group without login methods
  offers every login method of the account.
- **The labels name the group:** `dockflare.access.groups` is the group ID,
  and the three custom policy labels are empty.
- **After the deployment it also waits** until Dockflare's state shows the
  group applied to the route's Access application.

A route can move between the custom policy and a group in either direction
without deleting its Access application: run the command with or without
`--group`. The existing applications must already pass the checks with the
new login methods, though. For example, a route and backstop that offer
Google and the one-time PIN cannot move straight to a group that requires
Google only: holo stops before any change, and you first narrow them, or
delete the route's application, in Cloudflare Zero Trust. Running `--check --group` on a route that still uses the custom
policy logs the label changes and `not verified`.

**A group is shared.** Every route that uses the group gets its policy, so
editing the group in Dockflare's UI changes who reaches all of them. Run
`holo docker access dockflare --email <you> --group <id> --check` after you
edit it. Dockflare also keeps a group with one policy as a reusable
Cloudflare policy, `DockFlare-AccessGroup-<id>`, that other hosts on the same
Cloudflare account may use too. When the route deploys, Dockflare overwrites
that policy with this host's copy of the group, and holo does not prevent
this. Keep the group the same on every host that shares it.

**Limits.** One group per route; groups with IP, country, email-domain or
service-token rules are refused; the template's data directory must stay
bound to `/app/data`, and `STATE_FILE_PATH` must not be set.
