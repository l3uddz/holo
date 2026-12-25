# Routes

How to reach a service at `<service>.<public_domain>`, such as `web.example.com`.

## Ask for a route

Give the service two labels in its `compose.yml` or `compose.local.yml`:

```yaml
services:
  web:
    labels:
      holo.ingress: public   # public, private, direct or none
      holo.port: "8080"      # the container port
```

- `public`: through the Cloudflare tunnel, open to everyone.
- `private`: through the tunnel, behind a Cloudflare Access login.
- `direct`: through Caddy on ports 80 and 443 of the host, outside Cloudflare.
- `none`: no route.

Every route needs `public_domain`. Check it with
`holo config get public_domain`. A tunnel route needs the `dockflare`
service in `infra`, a direct route the `caddy` service.

For a new service, `holo docker new <stack>/<name> --image <image> --public 80`
writes the labels. For one that exists, use
`holo docker override <service> --label holo.ingress=private` and
`holo docker override <service> --label holo.port=8080`.

Then run `holo docker config <stack>`, and `holo docker up <stack>` when the
user asks. holo writes the route into `.compose.auto.ingress.yml`, joins the
service to this stack's `--internal` ingress network
(`<tunnel_network>_<stack>` or `<direct_network>_<stack>`), and keeps the
stack's default network too. On `holo docker up`, holo attaches `cloudflared`
or `caddy` to that stack's ingress network with `docker network connect`,
without recreating them. If holo warns `could not attach … controller`, the
controller can't reach that stack: fix the cause in the warning and run
`holo docker up <stack>` again.

## Custom rules

- Tunnel: for a custom hostname or path rules, set your own `dockflare.*`
  labels and keep `holo.ingress: public` or `private`. holo then only adds
  the tunnel network and writes no Access group: set `dockflare.access.groups`
  yourself. Without `holo.ingress`, the service never joins the network,
  and `up` warns that `dockflare.enable` is set without `holo.ingress`.
- Direct: your own `holo.caddy` labels win, and holo adds this stack's direct
  network and stamps `caddy_ingress_network` (unless you already set it).
  Labels that start with plain `caddy` do nothing. Do not set
  `caddy_ingress_network` by hand.
- A service on `network_mode: host` needs `lan_ip`. Any other
  `network_mode` gets no route.

## DNS records of direct routes

- holo manages them only when `public_domain`, `public_ip` and the key
  setting `CLOUDFLARE_API_TOKEN` are set.
- `holo docker up` creates an `A` or `AAAA` record to `public_ip` for each
  direct route, with the comment `holo: stack=<stack> service=<service>`.
- `holo docker up` deletes the records of its own services that are no
  longer direct. `holo docker down` keeps the records of direct services.
- holo never changes a record and never deletes one without its marker.
- Dockflare creates and deletes the `CNAME` of tunnel routes itself.

## Turn a route off on this host

These steps turn off a route that comes from `holo.ingress`:

1. `holo docker override <service> --label holo.ingress=none`
2. `holo docker up <stack>` when the user asks.

The Dockflare UI route comes from the `dockflare.*` labels of the
`dockflare` service, not from `holo.ingress`, so these steps leave it up.
Never add `holo.ingress` to the `dockflare` service. To turn the UI route
off, run `holo docker override dockflare --label dockflare.enable=false`,
then `holo docker up infra` when the user asks. Dockflare removes the route
only after its grace period, 8 hours by default. Details:
https://l3uddz.github.io/holo/dockflare.html#turn-the-ui-route-off

## Check

- If a route needs a network key the stack already declares (`holo_tunnel`
  or `holo_direct`), `config` and `up` stop. Rename that key in the stack
  and the services that use it.
- Read every warning of `holo docker config <stack>`. holo skips invalid
  routes.
- After `holo docker up`, a warning about no running container with
  `holo.ingress.controller` means the tunnel or Caddy is not running.
- A private route is public if Dockflare cannot find its Access group.
  Ask the user to open it in a private browser window and confirm the
  Cloudflare Access login.
- Caddy defaults to HTTP/2 over TCP (`http3` off) so direct routes use kernel
  TCP BBR instead of QUIC; change it with
  `holo docker configure caddy --set http3=true` or
  `holo docker configure caddy --set http3=false` when the user asks.
- The Caddy template also sets the non-inherited per-namespace TCP sysctls
  (`net.ipv4.tcp_slow_start_after_idle: "0"`, `net.ipv4.tcp_mtu_probing: "1"`,
  `net.ipv4.tcp_notsent_lowat: "131072"`) on the Caddy container; override
  individual keys in `caddy/compose.local.yml` when the user asks.
- Caddy sends to clients with the TCP congestion control of its container,
  which it takes from the host when it starts. Both should be BBR:
  `sysctl -n net.ipv4.tcp_congestion_control` shows `bbr`, and so does
  `sudo nsenter -t "$(docker inspect -f '{{.State.Pid}}' caddy)" -n cat /proc/sys/net/ipv4/tcp_congestion_control`.
  The Caddy image has no `cat`, so `docker exec` cannot read it. With
  `cubic`, TCP streams can stutter for clients on lossy links.
  Tell the user, and never change host settings or restart Caddy yourself.
  Steps: https://l3uddz.github.io/holo/host-setup.html#use-bbr-congestion-control
- If a service publishes a UDP port for media or QUIC, such as Silo with
  `direct_connections` or Caddy with `http3=true`, check the host's socket
  buffer limits: `sysctl net.core.rmem_max net.core.wmem_max`. Both should be
  at least 7500000 bytes (Silo asks for 7340032). Many hosts default to
  212992, which can slow these connections.
  Tell the user, and never change host settings yourself.
  Steps: https://l3uddz.github.io/holo/host-setup.html#network-buffers-for-tcp-and-quic

Details: https://l3uddz.github.io/holo/routes.html
