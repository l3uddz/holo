# Dockflare

This page helps you set up the tunnel that serves tunnel routes, reach the
Dockflare UI, and put that UI behind Cloudflare Access.

[Dockflare](https://github.com/ChrispyBacon-dev/DockFlare) reads the labels
of your containers and turns them into the routes of a Cloudflare tunnel. A
Cloudflare tunnel is an outgoing connection from your host to Cloudflare.
Visitors reach your services through Cloudflare, and the host opens no port
to the internet. cloudflared is the program that keeps the tunnel open. To
ask for a route on a service, see [Routes](routes.md).

## What the template makes

`holo docker new dockflare --template dockflare` makes one service with four
containers. holo puts it in the [infra stack](stacks.md#the-infra-stack).

- Dockflare, in external mode. It turns the labels of the routes into the
  configuration of the tunnel, and it starts no containers itself. It keeps
  its data in `${HOLO_DATA_DIR}/<name>`, so a backup of `data_dir` covers it.
  The data includes its encrypted configuration and the key for it.
- Redis, a cache for Dockflare that saves nothing.
- A Docker socket proxy
  ([wollomatic/socket-proxy](https://github.com/wollomatic/socket-proxy)).
  Only Dockflare can connect to it. It allows only ping, version, events, the
  container list and container inspect. It refuses every other request,
  also container logs, file archives and every write.
- cloudflared, which runs the tunnel. It carries the
  [controller label](routes.md#tunnel-controllers).

Redis and the proxy are on a network that has no route out of the host.
Dockflare shares no network with the services on `docker_network` or
`tunnel_network`. Only these can reach the Dockflare UI:

- cloudflared, for the [UI route](#reach-the-ui-through-the-tunnel).
- Redis and the socket proxy, on their internal network.
- The host itself at `127.0.0.1:5000`, also containers that use the host's
  network.

## Set up Dockflare

You need a Cloudflare account with a domain, and a host with holo and
Docker.

1. In the Cloudflare dashboard, create a tunnel. Go to Zero Trust >
   Networks > Tunnels, and use the connector type cloudflared. Keep the
   token and the tunnel ID that Cloudflare shows.
2. On the host, set the domain, make the service, and store the two values.
   `holo env set` asks for each value and does not show what you type:

   ```sh
   holo config set public_domain example.com
   holo docker new dockflare --template dockflare
   holo env set TUNNEL_TOKEN
   holo env set TUNNEL_ID
   ```

   `holo docker new` then prints the next steps. They are the steps on
   this page.
3. Make `${HOLO_DATA_DIR}/dockflare` owned by `uid`:`gid`. holo creates a
   missing folder as the user who runs holo, and never changes an owner. If
   you deployed with `sudo` or restored a backup, run
   `chown -R <uid>:<gid> <data_dir>/dockflare`. If you do not, Dockflare
   cannot save its configuration.
4. Run `holo docker up infra`. The port of the setup wizard is open only on
   the host itself if Docker Engine is 28.0.0 or newer. For older engines,
   see [Limits](#limits).
5. Finish the setup wizard at once, through an
   [SSH tunnel](#first-setup-through-an-ssh-tunnel). Whoever opens the
   wizard first sets up Dockflare. In the wizard, you type your Cloudflare
   API token.

When the wizard has your Cloudflare API token, Dockflare publishes its UI at
`https://dockflare.example.com`, behind its own login. See
[Reach the UI through the tunnel](#reach-the-ui-through-the-tunnel).

## First setup through an SSH tunnel

The Dockflare UI listens only on `127.0.0.1:5000` on the host. Other
computers cannot open it. This is safe, because whoever opens the setup
wizard first sets up Dockflare: the Cloudflare token and the login.

An SSH tunnel forwards a port on your own computer to a port on the host,
through your SSH login. Use it to open the wizard from your own computer.
In these steps, `alice` is your user on the host and `192.0.2.10` is the
address of the host. Use your own values.

1. On your own computer, open a terminal and run:

   ```sh
   ssh -L 5000:127.0.0.1:5000 alice@192.0.2.10
   ```

   The command logs you in to the host, as `ssh` always does. It also
   forwards port 5000 on your computer to `127.0.0.1:5000` on the host.
2. Keep this terminal open. The tunnel closes when the SSH session ends.
3. On the same computer, open `http://127.0.0.1:5000` in a browser.
4. Finish the setup wizard.
5. Close the tunnel: type `exit` in the SSH session, or close the terminal.

When it works, the browser shows the Dockflare setup wizard. After the
wizard, use the UI at `https://dockflare.example.com`. You do not need the
SSH tunnel again.

### Windows

Windows 10 and Windows 11 include the `ssh` command. Run the same command in
PowerShell.

If you use PuTTY, set the tunnel before you connect. Go to Connection >
SSH > Tunnels. Type `5000` as the source port and `127.0.0.1:5000` as the
destination, then select Add. Then connect to the host as usual.

### If something goes wrong

- If port 5000 is already in use on your computer, `ssh` says that it
  cannot listen on port 5000. Use another local port, such as 5001:

  ```sh
  ssh -L 5001:127.0.0.1:5000 alice@192.0.2.10
  ```

  Then open `http://127.0.0.1:5001`.
- If the browser gets no page and the SSH session says
  `Connection refused`, Dockflare is not running yet. On the host, run
  `holo docker up infra`, and wait until the containers start. Then
  load the page again.
- If the SSH login fails, the tunnel does not open. Make sure that you can
  log in with `ssh alice@192.0.2.10` and no `-L` option. Use the user name,
  the address and the key or password that you use for the host.

## Reach the UI through the tunnel

After the setup wizard, use this route to reach the Dockflare UI. The
template turns on a route for the UI at `<name>.<public_domain>`, such as
`dockflare.example.com`. The route uses the Access group
`public-default-bypass`. So anyone can reach the Dockflare login page, and
only the Dockflare user name and password protect the UI. You do not have to
do anything else.

holo plans no route for the UI, because Dockflare reads the labels on its
own container. So holo logs no route for it, adds no `holo.ingress.hostname`
label, and never puts Dockflare on `tunnel_network`. Do not add
`holo.ingress` to the Dockflare service.

## Put the UI behind Cloudflare Access

Cloudflare Access is a login that Cloudflare asks for before it lets a
visitor reach a hostname. `holo docker access` puts the UI route behind
Access through the Cloudflare API. Then it makes sure that Cloudflare asks
for a login:

```sh
holo env set CLOUDFLARE_API_TOKEN
holo docker access dockflare --email me@example.com
```

### The token

Create a Cloudflare API token (My Profile > API Tokens) for the account of
your zone, with these permissions:

- `Zone: Zone: Read`
- `Zone: DNS: Edit`, for the [DNS records](caddy.md#dns-records) of direct
  routes. `holo docker access` does not need it.
- `Zone: Access: Apps and Policies: Read`
- `Account: Access: Apps and Policies: Edit`
- `Account: Access: Organizations, Identity Providers, and Groups: Read`

holo reads `CLOUDFLARE_API_TOKEN` from its environment first, then from
`holo env`. It sends the token only to `https://api.cloudflare.com`. Like
every `holo env` variable, the token also goes to `docker` and to plugins.
This token is not the token that you type into the Dockflare setup wizard.

### Options

- `--email <address>`: who can log in. You must give it at least once, and
  you can give it more than once.
- `--login <name>`: the login method to offer, by its name or type in
  Cloudflare Zero Trust, such as `google` or `github`. You can give it more
  than once. Without it, holo offers every login method of the account. Add
  login methods in Cloudflare Zero Trust first.
- `--group <id>`: take the policy of the route from a Dockflare access group
  that you made in the Dockflare UI. Dockflare then shows the name of the
  group for the route. See
  [Use a Dockflare access group](#use-a-dockflare-access-group). The group
  sets the login methods, so you cannot use `--group` with `--login`.
- `--check`: run only the checks below, and change nothing. If the route is
  on, it also tests the login and logs `verified`. If not, it logs
  `not verified`. Run it again after an update of the Dockflare image.
- `--yes`: make every change without a question. Without it, holo asks
  before each change, and it needs a terminal.

### What it does

1. holo makes sure of these things, and changes nothing yet:
   - The service is an enabled service from the Dockflare template, and
     nobody edited its file. Its `compose.local.yml` sets no other
     `dockflare.*` label.
   - `public_domain` is set. The zone that holds the hostname is
     `public_domain` or one of its parents. holo logs the name and ID of the
     zone, and the account ID.
   - The token is active. The account has Cloudflare Zero Trust and at least
     one login method.
   - Every Access application of the account and the zone that covers the
     hostname is safe. holo stops at an application that covers a path,
     uses another wildcard, is not self-hosted, makes a path public,
     bypasses Access for preflight requests, lets a WARP session count as a
     login, or admits anyone other than the given emails.
2. holo logs its plan. If no Access application exists for
   `*.<public_domain>`, holo asks to create one that admits only the given
   emails. This is the backstop. Cloudflare then asks for a login on every
   first-level subdomain of `public_domain` that has no Access application
   of its own, whatever Dockflare does. This changes access for your other
   subdomains too. A subdomain without its own application now asks for a
   login. A route with its own application, such as a public route with
   `public-default-bypass`, keeps that application. A backstop that exists
   already must admit only the given emails.
3. holo asks to write the labels of the route into the `compose.local.yml`
   of the service, and to deploy the stack. The labels turn the route on.
   They give Dockflare a policy that allows only the given emails, so the
   file holds those addresses. With `--group`, the labels name the group
   instead, and the file holds no address. Before it deploys, holo reads
   the resolved Compose configuration. It makes sure that the labels of the
   route are exact, that no other service routes to the UI, and that port
   5000 is published on `127.0.0.1` only. It also makes sure that no
   container of another folder uses the Compose project of the stack. See
   [Shared hosts](stacks.md#shared-hosts). If one does, holo names that
   folder, puts `compose.local.yml` back and starts nothing.
4. holo deploys as `holo docker up` does. Then it waits up to 3 minutes until
   `https://<hostname>/` redirects to your Cloudflare Access login. It also
   waits up to 2 minutes until the Access application of Dockflare for the
   hostname admits only the given emails through the chosen login methods.

If a step fails after the deployment started, holo stops the Dockflare
container. It puts `compose.local.yml` back as it was, unless something else
changed the file during the run. Then it says what it confirmed. If it
cannot confirm the stop, it says so. Then run `docker stop dockflare`.

You can run the command again safely. It leaves labels that are already
set, uses a safe backstop again, and checks everything again.

### Before you run it

- The token must see every zone and every Access application of the
  account. holo can only judge what the token shows.
- Nobody else must change Access applications or the Compose files of the
  stack while the command runs. holo resolves the configuration again after
  the deployment, and stops the UI if it changed.
- With `--group`, nobody must edit that group in the Dockflare UI while the
  command runs. holo reads the group again while it waits, and stops the UI
  if the group changed.
- An Access application that covers exactly `dockflare.example.com` must
  already be what holo makes. If not, holo stops and asks you to delete
  it first. There is one exception: the application of Dockflare itself,
  `DockFlare-dockflare.example.com`, such as the public application of the
  route of the template. Dockflare replaces its policies from the new
  labels. So holo deploys and then waits, within the times above, until the
  route asks for the Access login and the application admits only the given
  emails.
- Never turn off the password login of Dockflare. See
  [Security notes](#security-notes).

### Do it by hand

You can do the same without the command:

1. In Cloudflare Zero Trust (Access > Applications), add a self-hosted
   application for `*.example.com` that admits only you. This is the
   backstop from step 2 above. The wildcard covers one level only. It
   covers `dockflare.example.com`, but not `a.b.example.com`. Do not give
   Dockflare a wildcard route for `*.example.com`, because Dockflare then
   takes over this application.
2. In the same list, make sure that no other application covers
   `dockflare.example.com` or one of its paths. A more specific application
   wins over the wildcard. So an application that bypasses Access opens the
   UI.
3. In the Dockflare UI, make sure that the Access group
   `authenticated-default` exists and admits your email address.
4. Give the route that group:

   ```sh
   holo docker override dockflare --label dockflare.access.groups=authenticated-default
   holo docker up infra
   ```

5. Open `https://dockflare.example.com` in a private browser window. You must
   get the Cloudflare Access login first, and the Dockflare UI only after you
   log in. If you get the Dockflare UI without a login, stop the route at
   once. See [Stopping the route at once](#stopping-the-route-at-once).

### Single sign-on

To log in through an identity provider such as GitHub or Google, add the
provider in Cloudflare Zero Trust. Then give it with `--login`:

```sh
holo docker access dockflare --email me@example.com --login github
```

The route does not use `dockflare_private_group`. So a change of that
preference never changes who reaches the Dockflare UI.

### Use a Dockflare access group

The list of rules in Dockflare shows the policy of a route by the name of
its group, such as "Authenticated SSO". It does so only when the route uses
an access group. With the custom policy that `holo docker access` writes by
default, Dockflare shows "Custom". To show a group instead:

1. In the Dockflare UI (Access Policies, Create New Group), make a group
   with your email addresses. You can also give it login methods. Write
   down its group ID, such as `sso`.
2. Run `holo docker access dockflare --email me@example.com --group sso`.
   Give the same emails as the group, because holo compares the group with
   them.

holo then works as above, with these differences:

- holo reads the group from the state of Dockflare, read-only, before it
  changes anything. The state is `state.json` in the data folder of the
  service (`<data_dir>/dockflare`). Dockflare writes it when you finish its
  setup wizard. holo reads only that group and the rule of Dockflare for the
  route. holo stops in these cases:
  - The group allows anyone other than exactly the given emails.
  - The group has a rule other than email addresses and login methods.
  - The group requires two login methods in one policy, so nobody can log
    in.
  - Somebody set the policy of the route in the Dockflare UI, which makes
    Dockflare ignore the labels.
  - The rule of Dockflare names an Access application that does not cover
    the route.
- The login methods come from the group. A group without login methods
  offers every login method of the account.
- The labels name the group. `dockflare.access.groups` is the group ID, and
  the three labels of the custom policy are empty.
- After the deployment, holo also waits until the state of Dockflare shows
  the group on the Access application of the route.

A route can move from the custom policy to a group, or back, without a
delete of its Access application. Run the command with or without
`--group`. But the applications that exist must pass the checks with the
new login methods. For example, a route and a backstop that offer Google and
the one-time PIN cannot move straight to a group that requires Google only.
holo stops before any change. First narrow the applications, or delete the
application of the route, in Cloudflare Zero Trust. If you run
`--check --group` on a route that still uses the custom policy, holo logs
the changes of the labels and `not verified`.

A group is shared. Every route that uses the group gets its policy. So an
edit of the group in the Dockflare UI changes who reaches all of them. After
you edit a group, run:

```sh
holo docker access dockflare --email <you> --group <id> --check
```

Dockflare also keeps a group with one policy as a reusable Cloudflare
policy, `DockFlare-AccessGroup-<id>`. Other hosts on the same Cloudflare
account can use it too. When the route deploys, Dockflare overwrites that
policy with the copy of the group on this host, and holo does not prevent
this. Keep the group the same on every host that shares it.

These limits apply to groups:

- A route has one group.
- holo refuses groups with IP, country, email-domain or service-token rules.
- The data folder of the template must stay bound to `/app/data`, and
  `STATE_FILE_PATH` must not be set.

## Access groups

A route names its Access group by its ID in Dockflare, such as
`authenticated-default`. If Dockflare cannot find that group, or a call to
the Access API of Cloudflare fails, Dockflare still publishes the route. But
the route then has no Access, so anyone can reach it. This is also true for
the built-in groups. Dockflare creates `authenticated-default` only when it
can read the email of your account and the one-time PIN login is set up.

Before a private route uses a group, make sure in the Dockflare UI that the
group exists and admits the right people. A group in the Dockflare UI does
not prove that Cloudflare protects the route. Dockflare keeps the group even
when the API call for the route fails. So open the route in a private
browser window, and expect the Cloudflare Access login.

## Turn the UI route off

Run these commands:

```sh
holo docker override dockflare --label dockflare.enable=false
holo docker up infra
```

Dockflare removes the route only after its grace period. The setup wizard
sets the grace period, which is 8 hours unless you change it. Until then,
the route stays up, with its Access application.

## Stopping the route at once

Use these steps to stop the UI route at once, for example after a failed
check. Rely on Cloudflare Access, not on Dockflare. In external mode, a
delete of the route in the Dockflare UI does not remove it from the tunnel.
Also, a restarted Dockflare can publish a rule again from its saved state
until its grace period ends.

1. Run `docker stop dockflare`. While Dockflare is stopped, the route
   reaches nothing. Your other routes keep working, because the
   configuration of the tunnel lives in Cloudflare. Keep Dockflare stopped
   until step 3 is done.
2. Turn the label off:
   `holo docker override dockflare --label dockflare.enable=false`.
3. In Cloudflare Zero Trust (Access > Applications), make sure that
   `dockflare.example.com` asks for a login. Find the application that
   covers it or one of its paths. Fix or delete an application that bypasses
   Access or admits too many people, so that the wildcard backstop applies.
   Then delete `dockflare.example.com` from the public hostnames of the
   tunnel, and its DNS record if one is left.
4. Run `holo docker up infra`. Dockflare can publish the rule again until
   its grace period ends, but Access now protects it. In a private window,
   make sure that `https://dockflare.example.com` gives the Access login or
   no page at all, never the Dockflare UI. If it gives the UI, stop
   Dockflare again, and do step 3 again.

## Security notes

- Never turn off the password login of Dockflare. On the public route of the
  template, it is the only protection. Behind Access, it is the second
  layer. The UI holds your Cloudflare API token, and it can read the
  environment of every container through the socket proxy.
- Keep the wildcard Access application for `*.example.com`. It is the
  backstop for any route that ends up without its own Access application.
  The README of Dockflare calls these zone-level defaults.
- Give the Cloudflare API token only the permissions that
  [the README of Dockflare](https://github.com/ChrispyBacon-dev/DockFlare/blob/v3.1.6/README.MD)
  lists for version 3.1.6: `Account:Cloudflare Tunnel:Write`,
  `Account:Account Settings:Read`, `Account:Access: Apps and Policies:Write`,
  `Account:Access: Organizations, Identity Providers, and Groups:Write`,
  `Account:Access: Service Tokens:Write`, `Zone:Zone:Read` and
  `Zone:DNS:Write`. Its optional email features need more.
- A hostname that you used before can bring back an old route. The setup
  wizard starts again whenever the data folder is empty, but routes and
  Access applications live in Cloudflare. Before you use a tunnel again
  with an empty data folder, delete the old `dockflare.example.com`
  hostname from the tunnel, and its Access application.

## Limits

- The template publishes the UI on `127.0.0.1` only. Docker Engine before
  28.0.0 can still let other hosts on the same Layer 2 network reach a port
  that is published on `127.0.0.1`. Use Docker Engine 28.0.0 or newer, or
  block such traffic with the firewall of the host.
- `holo docker new` compares only the service name with other registered
  stacks. It does not compare `<name>-redis`, `<name>-socket-proxy` and
  `<name>-cloudflared`.
- The tunnel token is in the environment of cloudflared. Anyone who can run
  `docker inspect` on the host can read it. Dockflare can read it too,
  through the inspect calls of the proxy.
- The socket proxy runs as `65534` with the group of the socket,
  [`docker_gid`](configuration.md#preferences). holo
  detects that group on a usual rootful host. If it cannot, Compose stops
  with `run holo config set docker_gid <gid>`.
- The image tags are fixed. When a newer holo changes them, it also raises
  the version of the template, and `holo update` rewrites the service file.
  To use other tags before that, set `image:` in `compose.local.yml`.

## If something goes wrong

- If `public_domain` is not set, `holo docker new --template dockflare`
  refuses to make the service. Dockflare publishes routes under
  `public_domain`, and its own UI is one of them. If you unset it later,
  `holo docker up`, `config` and `down` stop at the infra stack, with a hint
  that names `holo config set public_domain`.
- If `TUNNEL_TOKEN` or `TUNNEL_ID` is not stored, `holo docker up`, `config`
  and `down` stop at the infra stack, with a hint that names
  `holo env set`. If you remove one later, for example while you replace a
  token, `down` stops too. To recover, store any value again with
  `holo env set`, then run `holo docker down infra`.
- If Dockflare cannot save its configuration, its data folder has the wrong
  owner. See step 3 of [Set up Dockflare](#set-up-dockflare).
- If the UI route opens the Dockflare UI without the Access login after
  `holo docker access`, follow
  [Stopping the route at once](#stopping-the-route-at-once).
