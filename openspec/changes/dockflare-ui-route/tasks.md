# Tasks

## 1. Check the fallback hostname

- [ ] 1.1 Read how Dockflare v3.1.6 handles a hostname that matches no zone (`zone_resolver.py` and its caller on the label path). Check that a route turned on with `dockflare.public-domain-unset.invalid` creates no DNS record and no reachable route. Record the finding in design.md. If it can publish a reachable name, stop and bring the finding to the maintainer before going on. No commit of its own: the note goes into the commit of task 2.

## 2. Template v3 (commit `feat(docker): add an opt-in UI route to the Dockflare template`)

- [ ] 2.1 In `crates/holo-docker/src/templates/dockflare.yml`, give the `__NAME__` service a `labels` block with a comment. The comment says that the route is off, what it needs (`public_domain`, the Access policy), how to turn it on with `holo docker override __NAME__ --label dockflare.enable=true` and `holo docker up`, and to read the README's security notes first. The labels are:
  - `dockflare.enable: "false"`;
  - `dockflare.hostname: "__NAME__.${HOLO_PUBLIC_DOMAIN:-public-domain-unset.invalid}"`;
  - `dockflare.service: "http://__NAME__:5000"`;
  - `dockflare.access.groups: "authenticated-default"`.
- [ ] 2.2 In the same file, replace the `holo.ingress: private` advice in the `ports` comment with a pointer to the route above. Give `__NAME__-cloudflared` the networks `default` and `__NAME___egress`, with a comment on why it needs each. Update the steps in the header comment and the comment on `__NAME___egress`.
- [ ] 2.3 In `crates/holo-docker/src/scaffold.rs`, raise `Template::Dockflare`'s version to 3, and update the hash pinned in `template_versions_match_their_text`.
- [ ] 2.4 Update the template tests in `scaffold.rs`:
  - the UI stays on loopback, and only the `dockflare` service block has no `default` network;
  - the four route labels, with `dockflare.enable: "false"` and the `authenticated-default` literal, and no `HOLO_DOCKFLARE_PRIVATE_GROUP`;
  - `holo.ingress` appears in no label line;
  - cloudflared lists `default` and `dockflare_egress`;
  - redis and the socket proxy still join only `dockflare_internal`.
- [ ] 2.5 Add a unit test in `crates/holo-docker/src/ingress.rs`. A service with `dockflare.enable: "true"` and its other `dockflare.*` labels, but no `holo.ingress`, gets no wiring: no route and no network. A controller with `default` and another network gets `default` and the tunnel network.

## 3. Next steps (commit `feat(docker): name the Dockflare UI route in the next steps`)

- [ ] 3.1 In `crates/holo-docker/src/lib.rs`, add a seventh `info` line to the Dockflare next steps. It names, as optional, `holo docker override <name> --label dockflare.enable=true` and then `holo docker up`, and points to the README's security notes. It names no value.
- [ ] 3.2 Extend the end-to-end test in `crates/holo/tests/cli.rs` that checks the next steps, so it expects `holo docker override dockflare --label dockflare.enable=true` on stderr.

## 4. README (commit `docs(docker): document the Dockflare UI route and its limits`)

- [ ] 4.1 In the Dockflare section of `README.md`:
  - replace "only the host itself can reach its web UI" with what holds: other services share no network with Dockflare, and only cloudflared reaches it, for the route;
  - remove the `holo.ingress: private` advice from step 5;
  - add a subsection "Reaching the UI through the tunnel" with the two commands, the private-window check, how to turn the route off, and the grace period.
- [ ] 4.2 Rewrite the "Access groups" paragraph: Dockflare finds a policy by name. A missing or renamed policy, or a failed Access API call, publishes the route without Access. That holds for `authenticated-default` too, for example when Dockflare cannot read the account email. Drop "The built-in groups always exist".
- [ ] 4.3 Add the security notes:
  - the token permissions from Dockflare v3.1.6's README, with a link to it: `Account:Cloudflare Tunnel:Write`, `Account:Account Settings:Read`, `Account:Access: Apps and Policies:Write`, `Account:Access: Organizations, Identity Providers, and Groups:Write`, `Account:Access: Service Tokens:Write`, `Zone:Zone:Read` and `Zone:DNS:Write`;
  - never turn off Dockflare's password login;
  - a wildcard Access application for the zone as a backstop.
- [ ] 4.4 Add the caveats: a reused hostname with an empty data directory, and that the route gets no holo log line and no `holo.ingress.hostname` label.
- [ ] 4.5 Add the migration note: holo update rewrites the template to v3, and the next `up` recreates Dockflare and cloudflared, so routes drop for a moment. A Dockflare override with `holo.ingress: private` and `holo.port` must lose those two labels. Use only documentation values such as `example.com`.

## 5. Verify

- [ ] 5.1 In a throwaway scratch stack with a unique name and fake tunnel values, run a real `docker compose config` through `holo docker config`. Never print its output; check single fields with a JSON query:
  - without `public_domain`, the configuration is valid, `dockflare.enable` is `false`, and the hostname ends in `.public-domain-unset.invalid`;
  - after `holo docker override <name> --label dockflare.enable=true` with `public_domain` set, the label is `true` and the hostname is `<name>.example.com`;
  - cloudflared is on the default network, `<name>_egress` and the tunnel network. Dockflare is not on the tunnel network, and `compose.auto.ingress.yml` has no entry for it;
  - remove the scratch stack.
- [ ] 5.2 Run `openspec validate --all --strict` and `mise run ci`, and fix every finding.

## Workflow follow-up

- Sol reviews the implementation; fix the findings.
- Sync the delta spec into `openspec/specs/service-management/spec.md` and archive the change in the same PR.
- Open the PR into `main` for #29. Open acceptance needs a real tunnel: the login redirect, and `holo update` from v2 on the test server after a release.
