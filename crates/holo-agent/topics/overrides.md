# Overrides

How to change a service on this host with `compose.local.yml`.

## What it is

- `compose.local.yml` sits next to the `compose.yml` of a service. holo
  includes it after `compose.yml`, and Compose merges the two files with its
  usual rules.
- holo never rewrites it, also not during `holo update`.
- Use it for every change to a managed template file, and for host-only
  changes to a service from a shared stack repository (such as turning off a
  route with `holo.ingress=none` or a cross-stack link with
  `holo.networks=none`).
- Relative paths in it start from the service folder.
- holo does not load `compose.override.yml` for services.

## Change labels and variables

1. Set a label: `holo docker override <service> --label <key>=<value>`.
2. Set a variable: `holo docker override <service> --env <NAME>=<value>`.
3. Remove one: `holo docker override <service> --unset-label <key>` or
   `holo docker override <service> --unset-env <NAME>`.
4. Write under a helper container of the same folder, such as
   `dockflare-redis`: add `--compose-service <name>`, as in
   `holo docker override <service> --compose-service <name> --label <key>=<value>`.
5. Run `holo docker up <stack>` when the user asks.

Each flag can repeat. holo creates the file when it is missing, changes only
the lines of those entries, keeps comments, and never logs a value. Then it
validates the stack and puts the old file back when the check fails.

An unset removes the entry only from `compose.local.yml`. A label or variable
that `compose.yml` sets still applies. To change it, set another value.

To pass a secret, store it with `holo env set <NAME>` and write a reference,
so the file holds the name and not the value:

```sh
holo docker override web --env 'API_KEY=${API_KEY}'
```

Write `$$` for a literal `$` in a value.

## Other changes

For volumes, ports, images or removals, edit `compose.local.yml` directly.
Without flags, `holo docker override <service>` opens it in `$VISUAL` or
`$EDITOR`, which an agent cannot use.

- `!reset` removes a field: `labels: !reset {}`, `ports: !reset []`.
- `!override` replaces a field instead of merging it. It needs Docker
  Compose v2.24.4 or later; an older Compose merges the field without an
  error. Check with `docker compose version`.
- Then run `holo docker config <stack>` and fix every warning.

holo refuses flag edits on files with list-style labels, `!reset`, `<<:`
anchors or some multi-line values. Edit such a file directly.

## Never

- Never edit a managed template file (first line `# holo-template:`) or a
  `.compose.auto*.yml` file. Put the change in `compose.local.yml`.
- Never write a secret value in `compose.local.yml`. It is plain text.

## Check

- `holo docker config <stack>` must show no warning.
- `holo -v docker config <stack>` shows each include that has an override.

Details: https://l3uddz.github.io/holo/services.html#local-overrides
