# Caddy

This page helps you set up Caddy for direct routes, and lets holo create
their DNS records. It also explains what a direct route exposes. For other
terms, see [Words holo uses](README.md#words-holo-uses).

A direct route serves a service on ports 80 and 443 of the host, outside
the Cloudflare proxy and tunnel. To ask for a direct route on a service,
see [Direct routes](routes.md#direct-routes-direct).

## What the template makes

`holo docker new caddy --template caddy` creates two containers. holo puts
the service in the [infra stack](stacks.md#the-infra-stack).

- Caddy (caddy-docker-proxy 2.13.1). It runs as `uid`:`gid`, with a
  read-only filesystem and no capabilities. It sets four kernel network
  settings (`sysctls`) for unprivileged ports and TCP defaults. See
  [Container TCP defaults](#container-tcp-defaults). It publishes TCP 80 and
  TCP 443, and keeps HTTP/3 off by default
  (`holo.caddy.servers.protocols: "h1 h2"`) so direct streams use HTTP/2 over
  kernel TCP congestion control (such as BBR). Enabling the `http3` option
  publishes UDP 443 and turns HTTP/3 on. It keeps its certificates, its ACME
  account (the account that gets its certificates), and its saved
  configuration in `${HOLO_DATA_DIR}/<name>`, so a backup of `data_dir`
  covers it. Its admin API is off, unless a `holo.caddy` label turns it on.
- A Docker socket proxy, on a network of its own. Only Caddy can connect to
  it. It allows only ping, info, events, the container list, and the network
  list.

Caddy carries the label `holo.ingress.controller: direct`. See
[Direct controllers](routes.md#direct-controllers).

## Set up Caddy

Caddy sends to each client with the TCP congestion control of its
container, which the container takes from the host when it starts. Before
you start, turn on BBR as
[Use BBR congestion control](host-setup.md#use-bbr-congestion-control)
describes. BBR can make TCP streams faster for clients on lossy links,
such as satellite or mobile connections.

1. Allow TCP 80 and TCP 443 to the host, in its firewall and in any port
   forwarding (also allow UDP 443 if you enable HTTP/3). Docker opens
   published ports past `ufw` and `firewalld`. These ports are open as soon
   as Caddy runs, whatever those firewalls say.
2. Create the service:

   ```sh
   holo docker new caddy --template caddy
   ```

   On a terminal, holo asks whether to enable HTTP/3 (default: no). In a
   script, pass `--set http3=true` to enable it or omit `--set` to keep it
   off.

3. Create the data folder, owned by `uid`:`gid`. Do this after a restore
   too. If you do not, holo creates the folder as the user who runs holo.

   ```sh
   install -d -o <uid> -g <gid> <data_dir>/<name>
   ```

4. Let holo create the DNS records. Run
   `holo config set public_ip <address>`, and give `CLOUDFLARE_API_TOKEN`
   the permissions `Zone: Zone: Read` and `Zone: DNS: Edit`. See
   [DNS records](#dns-records). If you do not want holo to manage DNS,
   create the records by hand. For each direct service, create a DNS-only
   record (grey cloud, not proxied) for `<service>.<public_domain>` that
   points at the public address of the host.
5. Run `holo docker up infra`.

Caddy asks Let's Encrypt for the certificate when it sees the site. It gets
the certificate once the name points at the host.

Each routed stack gets its own `--internal` direct network
(`<direct_network>_<stack>`). Caddy reaches Let's Encrypt over its own egress
network (`holo_<name>_egress`), which the template creates for it. See
[Networks](networks.md).

## HTTP/3 and media streaming

HTTP/2 over kernel TCP BBR is usually faster and steadier than HTTP/3 for WAN
media streaming behind Caddy. When HTTP/3 is on, Caddy sends an `Alt-Svc`
header and browsers and Apple clients upgrade direct streams to QUIC over UDP.
Caddy's `quic-go` stack uses loss-based congestion control instead of kernel
TCP BBR, so high-bitrate media streams can slow down even when UDP buffers
are tuned.

For this reason, the Caddy template turns `http3` off by default: it omits
`443/udp` and sets `holo.caddy.servers.protocols: "h1 h2"`, so clients stay
on TCP (and clients with a cached `Alt-Svc` fall back to TCP right away).

To turn HTTP/3 on or off later, reconfigure Caddy and deploy `infra`:

```sh
holo docker configure caddy --set http3=true
holo docker up infra
```

If you turn HTTP/3 on, allow UDP 443 to the host and raise the host socket
buffer limits (`net.core.rmem_max` and `net.core.wmem_max`) as
[Network buffers for TCP and QUIC](host-setup.md#network-buffers-for-tcp-and-quic)
describes.

## Container TCP defaults

Docker gives each container its own network namespace (a separate copy of
the kernel network settings). A new container inherits
`net.ipv4.tcp_congestion_control`, `net.ipv4.tcp_rmem`, and
`net.ipv4.tcp_wmem` from the host, and uses the host's `net.core.rmem_max`
and `net.core.wmem_max` limits. Linux resets other per-namespace TCP
settings to kernel defaults each time Docker starts the container.

To keep direct routes tuned across container restarts, the Caddy template
sets four `sysctls` directly on the Caddy container:

- `net.ipv4.ip_unprivileged_port_start: "0"`: lets the non-root Caddy user
  bind ports 80 and 443 inside the container.
- `net.ipv4.tcp_slow_start_after_idle: "0"`: keeps the TCP congestion window
  open after idle gaps on long-lived HTTP/1.1 keep-alive and HTTP/2
  connections instead of dropping back to slow start.
- `net.ipv4.tcp_mtu_probing: "1"`: probes path MTU (the largest packet size
  a network path carries without fragmentation) only when it detects a black
  hole. It does nothing on clean paths and prevents stalls over PPPoE, VPN,
  CGNAT, mobile, or satellite links.
- `net.ipv4.tcp_notsent_lowat: "131072"`: caps unsent bytes queued in
  Caddy's kernel TCP send buffer at 128 KiB. HTTP/2 control and API frames
  then stay responsive instead of waiting behind megabytes of queued video
  or file data. 128 KiB still leaves enough buffer for BBR on high-bitrate
  streams.

These settings require Linux 4.15 or later and work in rootful and rootless
Docker because Caddy uses private bridge networks, never
`network_mode: host`.

To change a value or restore a kernel default (`1` for
`tcp_slow_start_after_idle`, `0` for `tcp_mtu_probing`, or `4294967295` for
`tcp_notsent_lowat`), override individual keys in `<name>/compose.local.yml`
with `holo docker override <name>` (replace `caddy` below if you chose
another service name):

```yaml
services:
  caddy:
    sysctls:
      net.ipv4.tcp_notsent_lowat: "4294967295"
```

Then run `holo docker up infra` to apply the change. For the host-side BBR
and buffer settings that Caddy inherits, see
[Network buffers for TCP and QUIC](host-setup.md#network-buffers-for-tcp-and-quic)
and [Use BBR congestion control](host-setup.md#use-bbr-congestion-control).

## DNS records

`holo docker up` creates the DNS record of each direct route in Cloudflare.
`up` and `down` delete the records that holo no longer needs.

### When holo manages records

holo manages records only when all of these are true:

- `public_domain` and `public_ip` are set.
- A Cloudflare API token is available, from `CLOUDFLARE_API_TOKEN` in the
  environment of holo or from `holo env set CLOUDFLARE_API_TOKEN`.
- The stack folder name uses only ASCII letters, digits, `.`, `_`, and `-`,
  and no other registered stack has that folder name.

If not, holo sends no request to Cloudflare. When a stack with direct routes
has no `public_ip` or no token, `up` logs one line that says what is
missing. Other commands, such as `holo docker config` and `disable`, never
change DNS records.

### The token

Create a Cloudflare API token (My Profile > API Tokens) for your zone, with
the permissions `Zone: Zone: Read` and `Zone: DNS: Edit`. Store it:

```sh
holo env set CLOUDFLARE_API_TOKEN
```

holo reads `CLOUDFLARE_API_TOKEN` from its environment first, then from
`holo env`. It sends the token only to `https://api.cloudflare.com`. Like
every `holo env` variable, the token also goes to `docker` and to plugins.
This token is not the token that you type into the Dockflare setup wizard.

holo learns that a permission is missing only from the Cloudflare response,
and then warns.

### What holo creates

For each direct route, holo creates a DNS-only record with an automatic TTL
(time to live), from `<service>.<public_domain>` to `public_ip`. It is an
`A` record for an IPv4 address, and an `AAAA` record for an IPv6 address.

- holo creates the record before the containers start, so that Caddy can
  get its certificate at once.
- holo creates nothing when the name already has a `CNAME` or a record of
  that type. If that record points elsewhere, or is proxied, holo warns and
  leaves it alone.
- Each record that holo creates has the comment
  `holo: stack=<stack> service=<service>`, with the stack folder name and the
  service name. This marker tells holo which records are its own.

### What holo deletes

holo deletes a record only when all of these are true:

- Its comment is exactly the marker of this stack.
- The service is no longer direct: it has another `holo.ingress`, it is
  disabled, or you remove its folder.
- No other registered stack has a folder of that name, with or without its
  `compose.yml`.
- This stack has no folder of that name without its `compose.yml`, such as
  one that a restore is writing.
- It is an `A` or `AAAA` record that is not proxied, named
  `<service>.<public_domain>`, and it points at `public_ip`.

holo reads the record again right before it deletes it. If its comment or
name changed, or it no longer meets the last condition in the list above,
holo keeps it.
holo cannot see a change that happens between that read and the delete.

holo never changes a record. It never deletes a record that has no marker,
has the marker of another stack, or points at another address.

A service with a Compose profile that is not active still counts as direct,
so its record stays. When holo cannot read the stack with every Compose
profile, it deletes only the records of services that are in the active
configuration and are not direct there. It warns when it keeps a record
for this reason.

### When holo deletes

- `up` deletes the records of removed and disabled services after
  `docker compose up -d` succeeds.
- `down` keeps the records of direct services. It deletes the records of
  disabled and removed services after the stack stops.
- `up` and `down` of several stacks handle each stack on its own.
- A service that moved to another registered stack keeps the record of the
  old stack.

### Switch a service to the tunnel

1. Change `holo.ingress: direct` to `public` or `private`.
2. Run `holo docker up`. holo deletes the record right before
   `docker compose up -d`, so that Dockflare can create its `CNAME` when the
   container starts.
3. If Compose does not recreate the container, restart it, or start a
   reconciliation (sync) in Dockflare, as the log line says.

Only `up` deletes the record. If the name still has an address record that holo must not
delete (such as one that you created by hand), `up` warns. That record
blocks the Dockflare `CNAME`. Delete the record. Then restart the service
or start a reconciliation in Dockflare.

### Switch a service to a direct route

1. Change `holo.ingress` to `direct`.
2. Run `holo docker up`.

The name can still have the Dockflare `CNAME`, which holo never changes.
holo warns. Dockflare deletes its record when you delete the rule in the
Dockflare UI, or when its grace period ends (8 hours by default). The next
`holo docker up` then creates the record. Until then, the name still reaches
the tunnel.

The Dockflare template runs cloudflared on its own (external mode). In this
mode, deleting a rule in the UI removes the `CNAME` and the Access
application. It leaves the route in the tunnel until Dockflare next updates
the tunnel. Nothing reaches that route once the `CNAME` is gone. The Dockflare
API also removes the route:
`POST /api/v2/rules/<hostname>%7C/force-delete`, with the Dockflare master
API key as a bearer token.

### Records that holo leaves for you

holo does not delete these records:

- The old records after you rename a stack folder, change `public_ip`, or
  change `public_domain`.
- The record of a direct service that sets its own `holo.caddy` labels.
  holo does not know its hostname. It creates none, and keeps a marked one
  while the service is direct.
- The hostnames of a service with its own `dockflare.*` labels. holo does
  not look for records that block them.
- The record of a moved service that is disabled in its new stack, through
  `down`.
- The records of a stack without `.holo-stack` and without a base
  `compose.yml`, when you remove its last service folder. holo sees an empty
  folder, such as a mount point that is down, and deletes nothing. The next
  `holo docker up` of a stack with a service writes the marker.

holo can delete a record that you still need if a service removes
`holo.ingress: direct` while keeping its own `holo.caddy` labels. Caddy
still serves that hostname, but holo deletes the marked record.

### Shared names and addresses

- Two hosts behind one public address, with stacks of the same folder name,
  cannot tell their records apart. They can delete the records of each
  other.
- An unregistered stack shares its marker with any other stack of the same
  folder name, as it already shares its Compose project name.
- A service that moved to an unregistered stack loses its record until the
  next `up` of that stack.
- Dockflare overwrites any `CNAME` at the name of a tunnel route, even one
  that points at the tunnel of another host.

## What a direct route exposes

- No login. A direct route is outside every Cloudflare Access application,
  including a `*.<public_domain>` application. Moving a service from
  `private` to `direct` removes its login, so the service must protect
  itself. Its hostname also appears in public certificate logs.
- The address of the host. The DNS-only record points at the public address
  of the host, which a tunnel route keeps hidden. Anyone can look it up, and
  reach the other open ports of the host too.
- Labels from any image. Caddy reads `holo.caddy` labels from every
  container on the host, even outside a stack's direct network. Docker copies
  image labels onto containers. Any container or image on the host can add or
  change any site, including another service route. With the access of
  Caddy, it can also set global Caddy configuration, such as the admin API
  or ACME account. It can also publish the Caddy data folder (with
  certificate keys) or the Docker socket proxy. Run only trusted images on
  a host with Caddy, and never put a secret in its environment (Dockflare
  labels carry the same trust).
- Per-stack isolation. Each stack with direct routes gets its own `--internal`
  direct network (`<direct_network>_<stack>`), so routed services in different
  stacks cannot reach each other even though Caddy connects to each of them.
  See [Networks](networks.md).

## If something goes wrong

A DNS problem never fails `up` or `down`. holo warns, names the step, and
goes on. Each DNS step stops after 10 seconds. For a stack without direct
services, a token without DNS permissions logs only at `debug`.

- If `up` warns that DNS steps ran out of time, the API was slow or there
  are many routes. The first DNS step of `up` runs before the containers
  start and has 10 seconds for all its requests. It reads the zone and
  the records of holo. Then, for each direct route, it checks the record and
  creates it if needed. It also checks each tunnel route. If the step runs
  out of time, the remaining routes warn, and the next `up` tries them
  again.
- If `up` logs that `public_ip` or the token is missing, set it. See
  [When holo manages records](#when-holo-manages-records).
- If `up` warns that a permission is missing, add `Zone: DNS: Edit` to the
  token in the Cloudflare dashboard.
- If `up` warns that no Cloudflare zone serves the name, make sure that
  `public_domain` is in a zone of your account, and add `Zone: Zone: Read`
  for that zone to the token.
- If Caddy gets no certificate, make sure that the name points at the host,
  and that TCP 80 and TCP 443 reach it.
- If the first certificate fails right after you switch a service from the
  tunnel to a direct route, Let's Encrypt may still have the tunnel's
  address cached. The error then names a Cloudflare address. Wait a few
  minutes: Caddy tries again by itself, and gets the certificate once the
  old record has expired.
- If the data folder of Caddy is not owned by `uid`:`gid`, change its
  owner as in step 3 of [Set up Caddy](#set-up-caddy).
- If a video stream stops and starts, or plays in slow motion, for clients
  on a satellite or mobile link, their lossy path may slow Caddy down. A
  slow upstream service can cause the same symptoms. Check that the host
  and Caddy use BBR, as
  [Use BBR congestion control](host-setup.md#use-bbr-congestion-control)
  describes. If you enabled `http3`, try turning it off with
  `holo docker configure caddy --set http3=false` and `holo docker up infra`,
  because BBR applies only to TCP, not to HTTP/3.
