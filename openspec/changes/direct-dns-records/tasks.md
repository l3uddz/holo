# Tasks

## 1. Cloudflare DNS records — `feat(cloudflare): read, create and delete dns records`

- [ ] 1.1 `client.rs`: add `delete`, sent through `request` like GET and POST, with the same origin check and no redirects; unit test with the local test server.
- [ ] 1.2 New `dns.rs`: `Record`, list by exact name, list by comment prefix, create, delete, with percent-encoded query values; unit tests for parsing, encoding, and the request paths.
- [ ] 1.3 `token.rs`: add `Zone: DNS: Edit` to `PERMISSIONS`, and `has_token(config)` without an error; update the tests that list the permissions.

## 2. Direct services in the plan — `feat(docker): list the direct services of a stack`

- [ ] 2.1 `ingress.rs`: `Plan` returns the services labelled `holo.ingress: direct`, also those without a route; unit tests for a bad port, own `holo.caddy` labels, and a taken name.

## 3. The DNS rules — `feat(docker): plan the dns records of direct routes`

- [ ] 3.1 New `dns_plan.rs`, pure: marker, create, warn, delete, and the IP comparison; unit tests for every rule of the design, including case, another stack, another host, a `CNAME`, a `TXT`, an IPv6 address, and a marker over 100 characters.

## 4. Records on up and down — `feat(docker): manage dns records of direct routes`

- [ ] 4.1 New `dns.rs`: the gate, the 30-second deadline, the client calls, and warnings for every error, with `debug` for a stack without direct services.
- [ ] 4.2 `deploy.rs`: `up` runs it after the networks and before the GHCR login; `down` reads the resolved configuration, then runs it in delete-only mode, only when the gate passes.
- [ ] 4.3 End-to-end tests with a fake Cloudflare API and the fake `docker`: create, keep, delete after a label change, delete on `down` for a disabled service, warn on a `CNAME`, a 403 that warns and exits 0, no request without `public_ip` or a token, no request from `config`, and `up --all` with two stacks.

## 5. Caddy template — `feat(docker): say that holo creates dns records in the caddy template`

- [ ] 5.1 `caddy.yml` step 3 and `caddy_next_steps`: holo creates the records when `public_ip` is set and the token has `Zone: DNS: Edit`, else create them by hand. Raise `Template::version` to 2 and update the pinned hash and the tests.

## 6. Documentation — `docs(readme): describe dns records of direct routes`

- [ ] 6.1 README: a "DNS records" part of the direct routes section (when, marker, delete rule, `--all`, the non-goals), the token permissions, and a note that existing tokens need `Zone: DNS: Edit`; drop the DNS line from the roadmap.
- [ ] 6.2 AGENTS.md: the new modules in the layout.

## 7. Specs and checks — `docs(openspec): archive direct-dns-records`

- [ ] 7.1 Sync the delta specs and archive the change; `openspec validate --all --strict`.
- [ ] 7.2 `mise run ci`.
- [ ] 7.3 Live check on the test server with a release-like build: create, keep, delete on `down` of a disabled service, and cleanup of every record and container made for the check.
