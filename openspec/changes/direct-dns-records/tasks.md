# Tasks

## 1. Cloudflare DNS records — `feat(cloudflare): read, create and delete dns records`

- [x] 1.1 `client.rs`: a `Method` enum for `send`, with `delete`, sent through `request` like GET and POST, with the same origin check and no redirects. Add unit tests with the local test server.
- [x] 1.2 New `dns.rs`: `Record` (with `proxied`), with these methods:
  - list by exact name;
  - list by comment prefix, with one filter per request;
  - read by ID;
  - create;
  - delete.

  Query values are percent-encoded. Add unit tests for:
  - parsing, the encoding, and the request paths;
  - empty, multi-page, and failed second-page lists in the DNS answer shape.
- [x] 1.3 `token.rs`:
  - add `Zone: DNS: Edit` to `PERMISSIONS`;
  - add `has_token(config)`, sharing the lookup with `Client::new`;
  - update the tests that list the permissions.

## 2. Direct services and other stacks — `feat(docker): list the direct services of a stack`

- [x] 2.1 `ingress.rs`:
  - add a pass of its own that returns the services labelled `holo.ingress: direct` from a configuration;
  - make it fail when `services` is missing or is not an object;
  - give `Plan` access to its tunnel routes, and return the services with their own `dockflare.*` labels.

  Add unit tests for:
  - a bad port, own `holo.caddy` labels, a taken name, and a controller label;
  - another `network_mode`, host mode without `lan_ip`, and a name that is not a DNS label;
  - `{}` and `{"services": {}}`.
- [x] 2.2 `stacks.rs`: a strict read of the stack itself and of the other registered stacks (directory name, service directory names, or unreadable, with an empty stack counting as unreadable), and whether another registered stack, by canonical path, has the marker name as its directory name. Add unit tests, including a stack registered under another name, a missing directory, an empty directory, a symlinked `--dir` whose link name is another registered stack's directory name, a registered entry with the same name whose directory is missing, a stack registered through a link whose target has the marker name, two registered stacks whose paths differ but canonicalize to one directory name, and a link to this same registered stack, which must not block.

## 3. The DNS rules — `feat(docker): plan the dns records of direct routes`

- [x] 3.1 New `dns_plan.rs`, pure: the marker and its checks, create, warn with the Dockflare hint, blocked tunnel routes from the outcome of phase 2, delete before and after `up -d`, rule 3 (another registered stack), the stack's own empty or unreadable state, the restart hint, and the IP comparison. Add unit tests for every rule of the design, including:
  - case, another stack, and another host;
  - a `.cfargotunnel.com` `CNAME`, another `CNAME`, and a `TXT`;
  - a moved service, a registered stack that cannot be read, and a moved service in a directory of another name;
  - a service with a direct route in this run is never a candidate, also when the kept set misses it;
  - the restart hint for `public` and for own `dockflare.*` labels, and none for `none`;
  - the stack itself empty or unreadable, with and without matching records;
  - a failed read again for a service with a tunnel route or own `dockflare.*` labels, when neither the list nor the read again confirmed a blocker: the fix in the delete warning; a blocker confirmed by the list or the read again: the fix in the blocked-tunnel warning, once;
  - an IPv6 address, and the other address family;
  - a proxied record, and a marker over 100 characters;
  - a service part that is not a DNS label, and a stack name with other characters.

## 4. Records on up and down — `feat(docker): manage dns records of direct routes`

- [x] 4.1 New `dns.rs`:
  - the gate, including the name check of condition 5, and a 10-second deadline per phase;
  - the client calls in the order of the design, and the read again before each delete;
  - a warning for every error, except a 401 or 403 in the zone lookup or a list request for a stack without direct services, which logs at `debug`;
  - a second pure step for the blocked-tunnel warnings from the outcomes of phase 2.
- [x] 4.2 `deploy.rs`:
  - a DNS mode that only the `up` and `down` commands set, so `holo docker access` deploys without DNS changes;
  - the `--profile *` read of the kept set;
  - keep a failed read of the active configuration apart from one without routes (`prepare_host` returns `Wired::default()` for both today);
  - on `up`: create, and list the tunnel routes' names, after the networks; delete the candidates in the active configuration after `pull`; delete the rest after `up -d`;
  - on `down`: read the kept set without planning routes, and delete after `docker compose down`.
- [x] 4.3 End-to-end tests with a fake Cloudflare API and the fake `docker`:
  - create, and keep;
  - delete after a service is removed, while another service remains;
  - switch direct to tunnel, with the delete before `up -d`;
  - switch tunnel to direct: a warning with the Dockflare hint, then a create once the `CNAME` is gone;
  - a tunnel route blocked by an unmarked `A` record;
  - a moved service switched to the tunnel, which warns and keeps the record;
  - a candidate made proxied between the phases;
  - a DELETE refused with 403 after the last direct service switches;
  - delete on `down` for a disabled service;
  - a warning for another `CNAME`;
  - a 403 that warns and exits with 0;
  - no request without `public_ip` or a token, from `config`, from `access`, or after a failed `config --format json`;
  - no delete after a failed `pull`, and none after a failed `--profile *` read on `down`;
  - a slow fake `pull` that does not use up a phase's deadline;
  - `up -d` that fails after a delete in phase 2;
  - a delete in phase 2 that fails, with the Dockflare warning;
  - a record that changes before the read again, including one given the marker and name of a kept service, one renamed, one of another type, and one deleted (404) before the read again;
  - a refused delete for a service switched to `holo.ingress: none`, with no Dockflare text;
  - a failed list of a tunnel name, then a blocker confirmed by the read again and a refused delete: one warning with the Dockflare fix;
  - a failed `--profile *` read with and without marked records;
  - a registered stack whose directory is missing;
  - a stack registered under a name other than its directory name;
  - no zone for the domain, a create that another run won, `holo docker disable`, and a marker over 100 characters;
  - a stack that is not registered and shares its directory name with a registered stack, chosen with `--dir` and from the current directory: the fake API gets no request;
  - `down` of a stack that is an empty directory deletes nothing, chosen with `--dir`, with the fake `docker` answering `{"services": {}}` and records that pass every other rule;
  - a symlinked `--dir` named after another registered stack sends no request;
  - a 403 at `debug` for a stack with tunnel routes only;
  - an inactive profile that keeps its record;
  - `up --all` with a service that moved between two stacks, in both orders;
  - an unchanged `down` command line without DNS management.

## 5. Caddy template — `feat(docker): say that holo creates dns records in the caddy template`

- [x] 5.1 `caddy.yml` step 3 and `caddy_next_steps`: holo creates the records when `public_ip` is set and the token has `Zone: DNS: Edit`; otherwise create them by hand. Raise `Template::version` to 2, and update the pinned hash and the tests.

## 6. Documentation — `docs(readme): describe dns records of direct routes`

- [ ] 6.1 README:
  - a "DNS records" part of the direct routes section: when holo manages records, the marker, the delete rule, switching to and from the tunnel, `--all`, the limits, and the non-goals;
  - the token permissions, with a note on which one is for DNS records;
  - after a switch to the tunnel, run `holo docker up` before `holo docker access`;
  - a note that existing tokens need `Zone: DNS: Edit`;
  - the DNS line removed from the roadmap.
- [ ] 6.2 AGENTS.md:
  - the new modules in the layout, and `direct-dns` in the list of capabilities;
  - a Dockflare image change must also recheck how Dockflare creates, overwrites, and deletes its `CNAME`, and when it reconciles.

## 7. Specs and checks — `docs(openspec): archive direct-dns-records`

- [ ] 7.1 Sync the delta specs and archive the change; `openspec validate --all --strict`.
- [ ] 7.2 `mise run ci`.
- [ ] 7.3 Live check on the test server, with a throwaway stack and hostname:
  - create, and keep;
  - switch to the tunnel and back;
  - delete on `down` of a disabled service;
  - check the real DELETE answer, `name.exact`, `comment.startswith`, and the 100-character comment limit;
  - check that `--profile * config --format json` prints `"services": {}` for a stack whose services are all disabled;
  - clean up every record and container made for the check.
