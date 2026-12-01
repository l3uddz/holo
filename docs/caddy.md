# Caddy

#### The Caddy service

`holo docker new caddy --template caddy` creates two containers:

- **Caddy** (caddy-docker-proxy 2.13.1). It runs as `uid`/`gid` with a
  read-only filesystem and no capabilities, and publishes TCP 80, TCP 443 and
  UDP 443 (HTTP/3). It keeps its certificates, its ACME account and its saved
  configuration in `${HOLO_DATA_DIR}/<name>`, so a backup of `data_dir`
  covers it. Its admin API is off, unless a `holo.caddy` label turns it on.
- **A Docker socket proxy** on a network of its own. It lets only Caddy
  connect, and allows only ping, info, events, the container list and the
  network list.

Before the first `holo docker up`:

1. Allow TCP 80, TCP 443 and UDP 443 to the host, in its firewall and in any
   port forwarding. Docker opens published ports past `ufw` and `firewalld`,
   so they are open as soon as Caddy runs, whatever those say.
2. Create the data folder owned by `uid`/`gid`, also after a restore:
   `install -d -o <uid> -g <gid> <data_dir>/<name>`. holo would otherwise
   create it as the user who runs holo.
3. Let holo create the DNS records: run `holo config set public_ip
   <address>`, and give `CLOUDFLARE_API_TOKEN` the `Zone: DNS: Edit`
   permission (see [DNS records](#dns-records)). Otherwise, create a
   DNS-only (grey cloud, not proxied) record for `<service>.<public_domain>`
   by hand for each direct service, pointing at the host's public address.
   Caddy asks Let's Encrypt for the certificate when it sees the site, and
   gets it once the name points at the host.

`direct_network` must stay a normal bridge network, which holo creates by
default: it is also Caddy's way out to Let's Encrypt.

#### DNS records

`holo docker up` creates the DNS record of each direct route in Cloudflare,
and `up` and `down` delete the records that holo no longer needs. holo does
this only when all of these hold:

- `public_domain` and `public_ip` are set;
- a Cloudflare API token is available, from `CLOUDFLARE_API_TOKEN` in holo's
  environment or from `holo env set CLOUDFLARE_API_TOKEN`;
- the stack directory name uses only ASCII letters, digits, `.`, `_` and
  `-`, and no other registered stack has that directory name.

Otherwise holo sends no request to Cloudflare. When a stack with direct
routes misses `public_ip` or the token, `up` logs one line that says what is
missing. Other commands, such as `holo docker config`, `disable` and
`access`, never change DNS records.

For DNS records, the token needs `Zone: Zone: Read` and `Zone: DNS: Edit`
(see the token under
[Reaching the UI through the tunnel](dockflare.md#reaching-the-ui-through-the-tunnel)).
holo learns that a permission is missing only from Cloudflare's answer, and
then warns.

**What holo creates.** For each direct route, a DNS-only record with an
automatic TTL from `<service>.<public_domain>` to `public_ip`: an `A` record
for an IPv4 address, an `AAAA` record for an IPv6 one. holo creates it before
the containers start, so Caddy can get its certificate at once. It creates
nothing when the name already has a `CNAME` or a record of that type. When
that record points elsewhere, or is proxied, holo warns and leaves it
alone. Each record holo creates has the comment
`holo: stack=<stack> service=<service>`, the stack directory name and the
service name. This marker is how holo knows its own records.

**What holo deletes.** holo deletes a record only when all of these hold:

- its comment is exactly this stack's marker;
- the service is no longer direct: it has another `holo.ingress`, it is
  disabled, or its directory is removed;
- no other registered stack has a directory of that name, with or without
  its `compose.yml`;
- this stack has no directory of that name without its `compose.yml`, such
  as one being restored;
- it is an `A` or `AAAA` record that is not proxied, named
  `<service>.<public_domain>`, and it points at `public_ip`.

holo reads the record again right before the delete. It keeps the record
unless its comment and name are still as listed, it is still an `A` or
`AAAA` record that is not proxied, and it still points at `public_ip`. A
change made in the moment between that read and the delete is not seen. holo never changes a record, and never deletes a
record that lacks its marker, has another stack's marker, or points at
another address. A service with a Compose profile that is not active still
counts as direct, so its record stays. When holo cannot read the stack with
every profile, it deletes only the records of services in the active
configuration that are not direct there, and warns when it keeps a record
for this reason.
`up` deletes the records of removed and disabled services after
`docker compose up -d` succeeds. `down` keeps the records of direct
services, and deletes those of disabled and removed services after the
stack stops. `up` and `down` of several stacks handle each stack on its own. A
service that moved to another registered stack keeps the record of the old
stack.

**Switching to the tunnel.** Change `holo.ingress: direct` to `public` or
`private`, then run `holo docker up`. holo deletes the record right before
`docker compose up -d`, so that Dockflare can create its `CNAME` when the
container starts. If the container is not recreated, restart it or start a
reconciliation in Dockflare, as the log line says. Run `holo docker up`
before `holo docker access`: only `up` deletes the record. When the name
still has an address record that holo may not delete, such as one you made
by hand, `up` warns that it blocks Dockflare's `CNAME`: delete it, then
restart the service or start a reconciliation in Dockflare.

**Switching to a direct route.** Change `holo.ingress` to `direct`, then run
`holo docker up`. The name may still have Dockflare's `CNAME`, which holo
never changes. holo warns, and Dockflare deletes its record when you delete
the rule in Dockflare's UI or when its grace period ends (8 hours by
default). The next `holo docker up` then creates the record. Until then, the
name still reaches the tunnel. holo's Dockflare template runs cloudflared on
its own (external mode), and there the UI's delete removes the `CNAME` and
the Access application but leaves the route in the tunnel until Dockflare
next updates the tunnel. Nothing reaches that route once the `CNAME` is gone.
Dockflare's API removes the route too:
`POST /api/v2/rules/<hostname>%7C/force-delete`, with Dockflare's master
API key as a bearer token.

**Problems.** A DNS problem never fails `up` or `down`: holo warns, names
the step, and goes on. Each DNS step stops after 10 seconds. For a stack
without direct services, a token without DNS permissions logs only at
`debug`.

**Limits.** holo leaves these records for you:

- the old records after you rename a stack directory, change `public_ip`
  or change `public_domain`;
- the record of a direct service that sets its own `holo.caddy` labels:
  holo does not know its hostname, so it creates none, and keeps a marked
  one while the service is direct;
- the hostnames of a service with its own `dockflare.*` labels, which holo
  does not check for blocking records;
- the record of a moved service that is disabled in its new stack, through
  `down`;
- the records of a stack without `.holo-stack` and without a base
  `compose.yml` whose last service directory is removed: holo sees an empty
  directory, such as a mount point that is down, and deletes nothing. The
  next `holo docker up` of a stack with a service writes the marker.

holo may also delete a record you still need:

- the record of a service that drops `holo.ingress: direct` but keeps its
  own `holo.caddy` labels, so Caddy still serves its name.

The first DNS step of `up`, before the containers start, has 10 seconds for
all its requests: the zone, holo's own records, then a check and maybe a
create per direct route, and a check per tunnel route. On a slow API, or
with many routes, the last of these run out of time and warn; the next
`up` tries them again.

Two hosts behind one public address, with stacks of the same directory
name, cannot tell their records apart and can delete each other's. An
unregistered stack shares its marker with any other stack of the same
directory name, as it already shares its Compose project name. A service
that moved to an unregistered stack loses its record until that stack's
next `up`. Dockflare overwrites any `CNAME` at the name of a tunnel route,
also one that points at another host's tunnel.


#### What a direct route exposes

- **No login.** A direct route is outside every Cloudflare Access
  application, also a `*.<public_domain>` one. Moving a service from
  `private` to `direct` removes its login, so the service must protect
  itself. Its hostname also appears in public certificate logs.
- **The host's address.** The DNS-only record points at the host's public
  address, which a tunnel route keeps hidden. Anyone can look it up and
  reach the host's other open ports too.
- **Labels from any image.** Caddy reads `holo.caddy` labels from every
  container on the host, also outside `direct_network`, and Docker copies an
  image's labels onto its containers. So any container or image you run on
  the host can add or change any site, also another service's route, and
  set Caddy's global options, such as its admin API or ACME account. It does
  so with Caddy's own access: it could publish Caddy's data folder, with the
  certificate keys, or the Docker proxy. Run only
  images you trust on a host with the Caddy service, and never put a secret
  in its environment. Dockflare's labels carry the same trust.
- **Shared networks.** With `direct_network` equal to `tunnel_network` or to
  `docker_network`, Caddy shares that network with its services, and can
  reach all of them. Keep the default to keep them apart.
