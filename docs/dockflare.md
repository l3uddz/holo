# Dockflare

This page helps you set up the tunnel that serves tunnel routes, reach the
Dockflare UI, and keep that UI safe. For other terms,
see [Words holo uses](README.md#words-holo-uses).

[Dockflare](https://github.com/ChrispyBacon-dev/DockFlare) reads the labels
of your containers and turns them into the routes of a Cloudflare tunnel. A
Cloudflare tunnel is an outgoing connection from your host to Cloudflare.
Visitors reach your services through Cloudflare, and the host opens no port
to the internet. cloudflared is the program that keeps the tunnel open. To
ask for a route on a service, see [Routes](routes.md).

## What the template makes

`holo docker new dockflare --template dockflare` creates one service with
four containers. holo puts it in the [infra stack](stacks.md#the-infra-stack).

- Dockflare, in external mode (it configures an existing tunnel and starts
  no containers itself). It turns the route labels into the tunnel
  configuration. It keeps its data in `${HOLO_DATA_DIR}/<name>`, so a backup
  of `data_dir` covers it. The data includes its encrypted configuration and
  the key for it.
- Redis, a cache for Dockflare that saves nothing.
- A Docker socket proxy
  ([wollomatic/socket-proxy](https://github.com/wollomatic/socket-proxy)).
  Only Dockflare can connect to it. It allows only ping, version, events, the
  container list, and container inspect. It refuses every other request,
  including container logs, file archives, and every write.
- cloudflared, which runs the tunnel. It carries the
  [controller label](routes.md#tunnel-controllers).

Redis and the proxy are on an internal network that has no route out of the
host. Dockflare shares no network with any stack default network or per-stack
tunnel network, and cloudflared joins only `holo_<name>_egress` plus each
routed stack's `--internal` tunnel network. Only these can reach the Dockflare
UI:

- cloudflared, for the [UI route](#reach-the-ui-through-the-tunnel).
- Redis and the socket proxy, on their internal network.
- The host itself at `127.0.0.1:5000`, and containers that use the host
  network.

## Set up Dockflare

You need a Cloudflare account with a domain, and a host with holo and
Docker.

1. In the Cloudflare dashboard, create a tunnel. Go to Zero Trust >
   Networks > Tunnels, and use the connector type cloudflared. Keep the
   token and the tunnel ID that Cloudflare shows.
2. On the host, set the domain, create the service, and store the two key
   settings. `holo env set` asks for each value and does not show what you
   type:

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
4. Run `holo docker up infra`. On Docker Engine 28.0.0 or newer, the setup
   wizard port is open only on the host itself. For older engines, see
   [Limits](#limits).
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

If you use PuTTY, set up the tunnel before you connect. Go to Connection >
SSH > Tunnels. Type `5000` as the source port and `127.0.0.1:5000` as the
destination. Select Add. Then connect to the host as usual.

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
  log in with `ssh alice@192.0.2.10` and no `-L` option. Use the username,
  the address, and the key or password that you use for the host.

## Reach the UI through the tunnel

After the setup wizard, use this route to reach the Dockflare UI. The
template turns on a route for the UI at `<name>.<public_domain>`, such as
`dockflare.example.com`. The route uses the Access group
`public-default-bypass`. Anyone can reach the Dockflare login page, and
only the Dockflare username and password protect the UI. You do not have to
do anything else.

holo plans no route for the UI, because Dockflare reads the labels on its
own container. So holo logs no route for it, adds no `holo.ingress.hostname`
label, and never puts Dockflare on any tunnel network. Do not add
`holo.ingress` to the Dockflare service.

## Protect the UI

Dockflare's own login protects the UI. The UI holds your Cloudflare API
token, so give it a strong password in the setup wizard, and keep the
password login on.

If you do not need the UI from outside the host, turn its route off. See
[Turn the UI route off](#turn-the-ui-route-off). You can still reach the UI
through an SSH tunnel, as in
[First setup through an SSH tunnel](#first-setup-through-an-ssh-tunnel).

## Access groups

A route names its Access group by its ID in Dockflare, such as
`authenticated-default`. If Dockflare cannot find that group, or a call to
the Cloudflare Access API fails, Dockflare still publishes the route. The
route then has no Access protection, so anyone can reach it. This is also
true for the built-in groups. Dockflare creates `authenticated-default` only
when it can read the email of your account and the one-time PIN login is set
up.

Before a private route uses a group, make sure in the Dockflare UI that the
group exists and admits the right people. A group in the Dockflare UI does
not prove that Cloudflare protects the route. Dockflare keeps the group even
when the API call for the route fails. Open the route in a private browser
window, and make sure that you get the Cloudflare Access login.

## Turn the UI route off

Run these commands:

```sh
holo docker override dockflare --label dockflare.enable=false
holo docker up infra
```

Dockflare removes the route only after its grace period (the delay before
removing an unused route). The setup wizard sets the grace period, which is
8 hours unless you change it. Until then, the route stays up. To stop it
sooner, see [Stopping the route at once](#stopping-the-route-at-once).

## Stopping the route at once

Use these steps to stop the UI route before the grace period ends. In
external mode, deleting the route in the Dockflare UI does not remove it
from the tunnel. Also, a restarted Dockflare can publish a rule again from
its saved state until its grace period ends.

1. Run `docker stop dockflare`. While Dockflare is stopped, the route
   reaches nothing. Your other routes keep working, because the tunnel
   configuration lives in Cloudflare.
2. Turn the label off:
   `holo docker override dockflare --label dockflare.enable=false`.
3. In Cloudflare Zero Trust (Networks > Tunnels), delete
   `dockflare.example.com` from the public hostnames of the tunnel. Also
   delete its DNS record if one is left.
4. Run `holo docker up infra`. In a private window, make sure that
   `https://dockflare.example.com` gives no page. If it gives the Dockflare
   login, Dockflare published the rule again: stop Dockflare, repeat step 3,
   and start Dockflare again after its grace period ends.

## Security notes

- Never turn off the password login of Dockflare. On the public route of the
  template, it is the only protection. The UI holds your Cloudflare API token, and it can read the
  environment of every container through the socket proxy.
- Keep the wildcard Access application for `*.example.com`. It is the
  backstop for any route that ends up without its own Access application.
  The Dockflare README calls these zone-level defaults.
- For version 3.1.6, give the Cloudflare API token only the permissions in
  [the Dockflare README](https://github.com/ChrispyBacon-dev/DockFlare/blob/v3.1.6/README.MD):
  `Account:Cloudflare Tunnel:Write`, `Account:Account Settings:Read`,
  `Account:Access: Apps and Policies:Write`,
  `Account:Access: Organizations, Identity Providers, and Groups:Write`,
  `Account:Access: Service Tokens:Write`, `Zone:Zone:Read`, and
  `Zone:DNS:Write`. Its optional email features need more.
- A hostname that you used before can bring back an old route. The setup
  wizard starts again whenever the data folder is empty, but routes and
  Access applications live in Cloudflare. Before you reuse a tunnel with an
  empty data folder, delete the old `dockflare.example.com` hostname from
  the tunnel and its Access application.

## Limits

- The template publishes the UI on `127.0.0.1` only. Docker Engine before
  28.0.0 can still let other hosts on the same local network (Layer 2) reach
  a port published on `127.0.0.1`. Use Docker Engine 28.0.0 or newer, or
  block such traffic with the host firewall.
- `holo docker new` compares only the service name with other registered
  stacks. It does not compare `<name>-redis`, `<name>-socket-proxy`, and
  `<name>-cloudflared`.
- The tunnel token is in the environment of cloudflared. Anyone who can run
  `docker inspect` on the host can read it. Dockflare can read it too,
  through the inspect calls of the proxy.
- The socket proxy runs as `65534` with the group of the socket,
  [`docker_gid`](configuration.md#preferences). holo detects that group on
  a usual rootful host. If it cannot, Compose stops with
  `run holo config set docker_gid <gid>`.
- The template pins fixed image tags. When a newer holo changes them, it
  also raises the version of the template, and `holo update` rewrites the
  service file. To use other tags before that, set `image:` in
  `compose.local.yml`.

## If something goes wrong

- If `public_domain` is not set, `holo docker new --template dockflare`
  refuses to create the service. Dockflare publishes routes under
  `public_domain`, and its own UI is one of them. If you unset it later,
  `holo docker up`, `config`, and `down` stop at the infra stack, with a
  hint that names `holo config set public_domain`.
- If `TUNNEL_TOKEN` or `TUNNEL_ID` is missing, `holo docker up`, `config`,
  and `down` stop at the infra stack, with a hint that names `holo env set`.
  If you remove one later, for example while you replace a token, `down`
  stops too. To recover, store any value again with `holo env set`. Then run
  `holo docker down infra`.
- If Dockflare cannot save its configuration, its data folder has the wrong
  owner. See step 3 of [Set up Dockflare](#set-up-dockflare).
- If the UI route still opens after you turned it off, follow
  [Stopping the route at once](#stopping-the-route-at-once).
