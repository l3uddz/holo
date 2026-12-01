# Spec Delta

## MODIFIED Requirements

### Requirement: Dockflare web UI

The `<name>` service SHALL publish container port 5000 on host port 5000 at `127.0.0.1` only, in the long port syntax, whatever `lan_ip` is. The template SHALL add no `holo.ingress` label, so holo plans no tunnel route for the UI and never adds `<name>` to `tunnel_network`. Its comments SHALL say how to reach the UI through an SSH tunnel, that a wider binding belongs in `compose.local.yml` after the setup wizard is done, and how to turn on the UI route.

#### Scenario: Host with a LAN address

- **GIVEN** `lan_ip` is `192.0.2.10`, and the host runs Docker Engine 28.0.0 or newer
- **WHEN** the Dockflare stack is up
- **THEN** the setup wizard is reachable at `http://127.0.0.1:5000` on the host, and not at `http://192.0.2.10:5000`

#### Scenario: Setup from another machine

- **GIVEN** the Dockflare stack is up on the host `server`
- **WHEN** the user runs `ssh -L 5000:127.0.0.1:5000 server` on their own machine
- **THEN** the wizard is reachable at `http://127.0.0.1:5000` on that machine

#### Scenario: No holo route for the UI

- **GIVEN** `public_domain` is `example.com`, and the UI route is turned on
- **WHEN** the user runs `holo docker config` for a stack with `dockflare`
- **THEN** `.compose.auto.ingress.yml` gives `dockflare-cloudflared` the tunnel network, and has no entry for `dockflare`
- **AND** holo logs no route for `dockflare`

### Requirement: Check after an edit flag

After an edit flag writes the file, holo SHALL validate the stack as `holo docker config` does. When validation fails, holo SHALL restore the file it changed, or remove the file it created, while the file is still what holo wrote. Then it SHALL validate the stack again in the same way, so the generated `.compose.auto*.yml` match the file as it is, and fail.

#### Scenario: The change breaks the stack

- **GIVEN** `web` has no `compose.local.yml`, and Compose rejects the stack only with the new label
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo removes `web/compose.local.yml`, logs that it checks the stack again without the change, and fails with an error that the change makes the stack's configuration invalid
- **AND** the generated files are the ones `holo docker config` writes for the stack without the change

#### Scenario: Validation fails with tunnel routes

- **GIVEN** the stack has tunnel routes, and only the check of the edit fails
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and `.compose.auto.ingress.yml` again holds the stack's routes

#### Scenario: The stack fails without the change too

- **GIVEN** Compose rejects the stack with or without the change
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo restores the file, and fails with an error that the stack's configuration is invalid also without the change, which says to run `holo docker config <stack>` to see why
- **AND** the generated files are the ones that a failed `holo docker config` leaves, so `.compose.auto.ingress.yml` may be missing
