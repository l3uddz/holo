# Caddy

This page helps you set up Caddy for direct routes, and lets holo create
their DNS records. It also says what a direct route exposes.

A direct route serves a service on ports 80 and 443 of the host, outside
the proxy and the tunnel of Cloudflare. To ask for a direct route on a
service, see [Direct routes](routes.md#direct-routes-direct).

## What the template makes

`holo docker new caddy --template caddy` makes two containers. holo puts the
service in the [infra stack](stacks.md#the-infra-stack).

- Caddy (caddy-docker-proxy 2.13.1). It runs as `uid`:`gid`, with a
  read-only filesystem and no capabilities. It publishes TCP 80, TCP 443 and
  UDP 443 (HTTP/3). It keeps its certificates, its ACME account and its
  saved configuration in `${HOLO_DATA_DIR}/<name>`, so a backup of
  `data_dir` covers it. Its admin API is off, unless a `holo.caddy` label
  turns it on.
- A Docker socket proxy, on a network of its own. Only Caddy can connect to
  it. It allows only ping, info, events, the container list and the network
  list.

Caddy carries the label `holo.ingress.controller: direct`. See
[Direct controllers](routes.md#direct-controllers).

## Set up Caddy

1. Allow TCP 80, TCP 443 and UDP 443 to the host, in its firewall and in
   any port forwarding. Docker opens published ports past `ufw` and
   `firewalld`. So these ports are open as soon as Caddy runs, whatever
   those firewalls say.
2. Make the service:

   ```sh
   holo docker new caddy --template caddy
   ```

3. Create the data folder, owned by `uid`:`gid`. Do this also after a
   restore. If you do not, holo creates the folder as the user who runs
   holo.

   ```sh
   install -d -o <uid> -g <gid> <data_dir>/<name>
   ```

4. Let holo create the DNS records. Run
   `holo config set public_ip <address>`, and give `CLOUDFLARE_API_TOKEN`
   the permission `Zone: DNS: Edit`. See [DNS records](#dns-records). If you
   do not want this, create the records by hand. For each direct service,
   create a DNS-only record (grey cloud, not proxied) for
   `<service>.<public_domain>`, which points at the public address of the
   host.
5. Run `holo docker up infra`.

Caddy asks Let's Encrypt for the certificate when it sees the site. It gets
the certificate once the name points at the host.

`direct_network` must stay a normal bridge network, which holo creates by
default. Caddy also uses it to reach Let's Encrypt.

## DNS records

`holo docker up` creates the DNS record of each direct route in Cloudflare.
`up` and `down` delete the records that holo no longer needs.

### When holo manages records

holo manages records only when all of these are true:

- `public_domain` and `public_ip` are set.
- A Cloudflare API token is available, from `CLOUDFLARE_API_TOKEN` in the
  environment of holo or from `holo env set CLOUDFLARE_API_TOKEN`.
- The stack folder name uses only ASCII letters, digits, `.`, `_` and `-`,
  and no other registered stack has that folder name.

If not, holo sends no request to Cloudflare. When a stack with direct routes
has no `public_ip` or no token, `up` logs one line that says what is
missing. Other commands, such as `holo docker config`, `disable` and
`access`, never change DNS records.

For DNS records, the token needs `Zone: Zone: Read` and `Zone: DNS: Edit`.
See [The token](dockflare.md#the-token). holo learns that a permission is
missing only from the answer of Cloudflare, and then warns.

### What holo creates

For each direct route, holo creates a DNS-only record with an automatic TTL,
from `<service>.<public_domain>` to `public_ip`. It is an `A` record for an
IPv4 address, and an `AAAA` record for an IPv6 address.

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
  disabled, or its folder is removed.
- No other registered stack has a folder of that name, with or without its
  `compose.yml`.
- This stack has no folder of that name without its `compose.yml`, such as
  one that a restore is writing.
- It is an `A` or `AAAA` record that is not proxied, named
  `<service>.<public_domain>`, and it points at `public_ip`.

holo reads the record again right before the delete. It keeps the record
unless its comment and name are still as listed, it is still an `A` or
`AAAA` record that is not proxied, and it still points at `public_ip`. holo
does not see a change in the moment between that read and the delete.

holo never changes a record. It never deletes a record that has no marker,
has the marker of another stack, or points at another address.

A service with a Compose profile that is not active still counts as direct,
so its record stays. When holo cannot read the stack with every profile, it
deletes only the records of services that the active configuration has and
that are not direct there. It warns when it keeps a record for this reason.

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
3. If the container is not recreated, restart it, or start a reconciliation
   in Dockflare, as the log line says.

Run `holo docker up` before `holo docker access`, because only `up` deletes
the record. If the name still has an address record that holo must not
delete, such as one that you made by hand, `up` warns that it blocks the
`CNAME` of Dockflare. Delete the record, then restart the service or start a
reconciliation in Dockflare.

### Switch a service to a direct route

1. Change `holo.ingress` to `direct`.
2. Run `holo docker up`.

The name can still have the `CNAME` of Dockflare, which holo never changes.
holo warns. Dockflare deletes its record when you delete the rule in the
Dockflare UI, or when its grace period ends (8 hours by default). The next
`holo docker up` then creates the record. Until then, the name still reaches
the tunnel.

The Dockflare template runs cloudflared on its own (external mode). In this
mode, a delete in the UI removes the `CNAME` and the Access application, but
it leaves the route in the tunnel until Dockflare next updates the tunnel.
Nothing reaches that route once the `CNAME` is gone. The API of Dockflare
removes the route too:
`POST /api/v2/rules/<hostname>%7C/force-delete`, with the master API key of
Dockflare as a bearer token.

### Records that holo leaves for you

holo does not delete these records:

- The old records after you rename a stack folder, change `public_ip` or
  change `public_domain`.
- The record of a direct service that sets its own `holo.caddy` labels.
  holo does not know its hostname. So it creates none, and keeps a marked
  one while the service is direct.
- The hostnames of a service with its own `dockflare.*` labels. holo does
  not look for records that block them.
- The record of a moved service that is disabled in its new stack, through
  `down`.
- The records of a stack without `.holo-stack` and without a base
  `compose.yml`, whose last service folder is removed. holo sees an empty
  folder, such as a mount point that is down, and deletes nothing. The next
  `holo docker up` of a stack with a service writes the marker.

holo can also delete a record that you still need: the record of a service
that drops `holo.ingress: direct` but keeps its own `holo.caddy` labels, so
that Caddy still serves its name.

### Shared names and addresses

- Two hosts behind one public address, with stacks of the same folder name,
  cannot tell their records apart. They can delete the records of each
  other.
- An unregistered stack shares its marker with any other stack of the same
  folder name, as it already shares its Compose project name.
- A service that moved to an unregistered stack loses its record until the
  next `up` of that stack.
- Dockflare overwrites any `CNAME` at the name of a tunnel route, also one
  that points at the tunnel of another host.

## What a direct route exposes

- No login. A direct route is outside every Cloudflare Access application,
  also a `*.<public_domain>` one. A move of a service from `private` to
  `direct` removes its login, so the service must protect itself. Its
  hostname also appears in public certificate logs.
- The address of the host. The DNS-only record points at the public address
  of the host, which a tunnel route keeps hidden. Anyone can look it up, and
  reach the other open ports of the host too.
- Labels from any image. Caddy reads `holo.caddy` labels from every
  container on the host, also outside `direct_network`. Docker copies the
  labels of an image onto its containers. So any container or image that
  you run on the host can add or change any site, also the route of another
  service. It can also set the global options of Caddy, such as its admin
  API or ACME account. It does so with the access of Caddy. It can publish
  the data folder of Caddy, with the certificate keys, or the Docker proxy.
  Run only images that you trust on a host with the Caddy service, and never
  put a secret in its environment. The labels of Dockflare carry the same
  trust.
- Shared networks. If `direct_network` is the same as `tunnel_network` or
  `docker_network`, Caddy shares that network with its services, and can
  reach all of them. Keep the default to keep them apart.

## If something goes wrong

A DNS problem never fails `up` or `down`. holo warns, names the step, and
goes on. Each DNS step stops after 10 seconds. For a stack without direct
services, a token without DNS permissions logs only at `debug`.

- If `up` warns that DNS steps ran out of time, the API was slow or there
  are many routes. The first DNS step of `up`, before the containers start,
  has 10 seconds for all its requests: the zone, the records of holo, then a
  check and maybe a create for each direct route, and a check for each
  tunnel route. The last of these run out of time and warn. The next `up`
  tries them again.
- If `up` logs that `public_ip` or the token is missing, set it. See
  [When holo manages records](#when-holo-manages-records).
- If `up` warns that a permission is missing, add `Zone: DNS: Edit` to the
  token in the Cloudflare dashboard.
- If Caddy gets no certificate, make sure that the name points at the host,
  and that TCP 80 and TCP 443 reach it.
- If the data folder of Caddy is not owned by `uid`:`gid`, change its
  owner as in step 3 of [Set up Caddy](#set-up-caddy).
