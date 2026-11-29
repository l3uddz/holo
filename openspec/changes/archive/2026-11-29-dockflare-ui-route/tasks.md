# Tasks

## 1. Template v3 (commit `feat(docker): add an opt-in UI route to the Dockflare template`)

- [x] 1.1 In `crates/holo-docker/src/templates/dockflare.yml`, give the `__NAME__` service a `labels` block with a comment. The comment says that the route is off, what it needs (`public_domain`, the Access policy), how to turn it on with `holo docker override __NAME__ --label dockflare.enable=true` and `holo docker up`, and to read the README's security notes first. The labels are:
  - `dockflare.enable: "false"`;
  - `dockflare.hostname: "__NAME__.${HOLO_PUBLIC_DOMAIN:-public-domain-unset.invalid}"`;
  - `dockflare.service: "http://__NAME__:5000"`;
  - `dockflare.access.groups: "authenticated-default"`.
- [x] 1.2 In the same file, replace the `holo.ingress: private` advice in the `ports` comment with a pointer to the route above. Give `__NAME__-cloudflared` the networks `default` and `__NAME___egress`, with a comment on why it needs each. Update the steps in the header comment and the comment on `__NAME___egress`.
- [x] 1.3 In `crates/holo-docker/src/scaffold.rs`, raise `Template::Dockflare`'s version to 3, and update the hash pinned in `template_versions_match_their_text`.
- [x] 1.4 Update the template tests in `scaffold.rs`:
  - the UI stays on loopback, and only the `dockflare` service block has no `default` network;
  - the four route labels, with `dockflare.enable: "false"` and the `authenticated-default` literal, and no `HOLO_DOCKFLARE_PRIVATE_GROUP`;
  - `holo.ingress` appears in no label line;
  - cloudflared lists `default` and `dockflare_egress`;
  - redis and the socket proxy still join only `dockflare_internal`.
- [x] 1.5 Add a unit test in `crates/holo-docker/src/ingress.rs`. A service with `dockflare.enable: "true"` and its other `dockflare.*` labels, but no `holo.ingress`, gets no wiring: no route and no network. A controller with `default` and another network gets `default` and the tunnel network.

## 2. Next steps (commit `feat(docker): name the Dockflare UI route in the next steps`)

- [x] 2.1 In `crates/holo-docker/src/lib.rs`, add a seventh `info` line to the Dockflare next steps. It names, as optional, `holo docker override <name> --label dockflare.enable=true` and then `holo docker up`, and points to the README's security notes. It names no value.
- [x] 2.2 Extend the end-to-end test in `crates/holo/tests/cli.rs` that checks the next steps, so it expects `holo docker override dockflare --label dockflare.enable=true` on stderr.

## 3. README (commit `docs(docker): document the Dockflare UI route and its limits`)

- [x] 3.1 In the Dockflare section of `README.md`:
  - replace "only the host itself can reach its web UI" with what holds: services on the stack network and the tunnel network share no network with Dockflare. Only cloudflared reaches it, for the route. Redis and the socket proxy share its internal network, and a container on the host's network reaches `127.0.0.1:5000`;
  - remove the `holo.ingress: private` advice from step 5;
  - add a subsection "Reaching the UI through the tunnel". Access is a precondition. Tasks 5.2 and 6.2 set the final order of the steps:
    1. set `public_domain`;
    2. add a wildcard Access application for the zone;
    3. check that no other application covers the hostname;
    4. check in Dockflare's UI that the group `authenticated-default` exists and admits your email;
    5. run the two commands;
    6. open the route in a private window and expect the Access login, then the UI after a login;
    7. if the check fails, stop the route at once (tasks 5.1 and 6.1).

    It also says how to turn the route off, and that the label alone leaves the route up for the grace period.

    Present this route as the usual way to reach the UI of a headless host, and the SSH forward as the way for the setup wizard. For an SSO login, the subsection says to create an Access group in Dockflare that uses the identity provider, and to point the route at it with `holo docker override <name> --label dockflare.access.groups=<group>`. The same checks apply to that group.
- [x] 3.2 Rewrite the "Access groups" paragraph: Dockflare finds a policy by name. A missing or renamed policy, or a failed Access API call, publishes the route without Access. That holds for `authenticated-default` too, for example when Dockflare cannot read the account email. Drop "The built-in groups always exist".
- [x] 3.3 Add the security notes:
  - the token permissions from Dockflare v3.1.6's README, with a link to it: `Account:Cloudflare Tunnel:Write`, `Account:Account Settings:Read`, `Account:Access: Apps and Policies:Write`, `Account:Access: Organizations, Identity Providers, and Groups:Write`, `Account:Access: Service Tokens:Write`, `Zone:Zone:Read` and `Zone:DNS:Write`;
  - never turn off Dockflare's password login;
  - a wildcard Access application for the zone as a backstop.
- [x] 3.4 Add the caveats: a reused hostname with an empty data directory, and that the route gets no holo log line and no `holo.ingress.hostname` label.
- [x] 3.5 Add the migration note: holo update rewrites the template to v3, and the next `up` recreates Dockflare and cloudflared, so routes drop for a moment. Untuned services need no step. Before the first v3 `up`, check each case from design.md, Risks, and fix it:
  - a tunnel rule to `<name>:5000` in the tunnel's public hostnames: delete it;
  - a cloudflared override with `network_mode`: remove it, because v3 sets networks;
  - a cloudflared override with its own networks: it now also gets `default` and `<name>_egress`;
  - a Dockflare override with `dockflare.*` labels: indexed routes now come with the template's root route while `dockflare.enable` is `true`, and a singular `dockflare.access.group` loses to the template's `dockflare.access.groups`, so set `dockflare.access.groups` instead;
  - a Dockflare override with `holo.ingress: private` and `holo.port`: remove both, and use the template's route.

  Use only documentation values such as `example.com`.

## 4. Verify

- [x] 4.1 In a throwaway scratch stack with a unique name and fake tunnel values, run a real `docker compose config` through `holo docker config`. Never print its output; check single fields with a JSON query:
  - without `public_domain`, the configuration is valid, `dockflare.enable` is `false`, and the hostname ends in `.public-domain-unset.invalid`;
  - after `holo docker override <name> --label dockflare.enable=true` with `public_domain` set, the label is `true` and the hostname is `<name>.example.com`;
  - cloudflared is on the default network, `<name>_egress` and the tunnel network. Dockflare is not on the tunnel network, and `compose.auto.ingress.yml` has no entry for it;
  - with a non-default service name, merge v3 with each v2 override case of task 3.5. Check that each behaves as the README says: `network_mode` on cloudflared fails Compose, and the others resolve with the labels and networks given;
  - remove the scratch stack.
- [x] 4.2 Run `openspec validate --all --strict` and `mise run ci`, and fix every finding.

## 5. Implementation review (commit `fix(docker): close the gaps the review of the UI route found`)

- [x] 5.1 Replace the README's advice to delete the route in Dockflare's UI with the procedure for an immediate stop from design.md, Risks: stop Dockflare, turn the label off, delete the public hostname in Cloudflare before its Access application, `up`, and check twice.
- [x] 5.2 Make a wildcard Access application for the zone a step before the opt-in, and say that a group in Dockflare's UI does not prove protection. The spec's login scenario names effective Cloudflare protection.
- [x] 5.3 Tell users to remove a rule to `<name>:5000` at its source before the first v3 `up`, then check the tunnel's public hostnames.
- [x] 5.4 Name Docker Engine 28.0.0 or a host firewall in the README's Limits for a host-only UI, and in the loopback scenario.
- [x] 5.5 Pin the template tests: the UI's exact port mapping and labels, the exact network set of every service, no `network_mode`, and no `holo.ingress` key, quoted or not, except cloudflared's controller label.
- [x] 5.6 Use a concrete group ID in the SSO example, so the shell does not read `<group>` as a redirection.

## 6. Re-check (commit `fix(docker): rely on Access to stop the Dockflare UI route`)

- [x] 6.1 Rewrite the immediate stop so it relies on Access, because a restarted Dockflare can publish the rule again: stop Dockflare and keep it stopped, turn the label off, make Access cover the hostname, delete the public hostname and DNS record, then `up` and check that the UI never shows without a login.
- [x] 6.2 Before the opt-in, check that no more specific Access application covers the hostname or its paths. Say that the wildcard covers one level, changes access for other subdomains, and must stay separate from any Dockflare wildcard route.
- [x] 6.3 In the v2 check, remove a rule to the UI at its source while v2 runs, apply it with `up`, wait until Dockflare drops it, then delete what is left in Cloudflare. A user who cannot wait sets up Access first.
- [x] 6.4 Name the Engine requirement in setup step 4, point the template's opt-in comment to the Access checks, update the pinned hash, and say that the template tests read the template's block syntax.

## Workflow follow-up

- Sol reviews the implementation; fix the findings.
- Sync the delta spec into `openspec/specs/service-management/spec.md` and archive the change in the same PR.
- Open the PR into `main` for #29. Open acceptance needs a real tunnel and a release, on the test server:
  - the pre-update check, then `holo update` from v2; Dockflare keeps its configuration;
  - with the route off, no tunnel rule reaches `<name>:5000`;
  - with the route on, a private window gets the Access login, and an admitted identity then gets the UI;
  - a container on the stack network and a routed container on the tunnel network cannot connect to `<name>:5000`.
