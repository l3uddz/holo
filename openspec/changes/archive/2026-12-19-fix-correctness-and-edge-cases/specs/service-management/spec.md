# Spec Delta

## ADDED Requirements

### Requirement: Top-level sequence override files

An edit flag SHALL refuse a `compose.local.yml` whose top level is a YAML sequence (starting with `- `) rather than a mapping, naming the file and line number and leaving the file unchanged.

#### Scenario: Top-level sequence file refused

- **GIVEN** `compose.local.yml` starts with `- services:` as a top-level YAML sequence
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo refuses the file with its path and line number and writes nothing

## MODIFIED Requirements

### Requirement: Image reference check

`holo docker new` SHALL check the image with a basic reference check of `[registry[:port]/]path[:tag][@algorithm:digest]`, such as `nginx:1.27`, `ghcr.io/owner/app:v1`, or `registry:5000/app@sha256:<digest>`. The check SHALL catch typos such as an empty tag, upper-case letters or leading/trailing separators in the path, or malformed algorithm/digest segments, not every invalid reference.

#### Scenario: Empty tag

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web --image nginx:`
- **THEN** holo fails with an error that `nginx:` is not an image reference, and creates nothing

#### Scenario: Malformed digest or trailing repository separator

- **GIVEN** one stack is registered
- **WHEN** the user runs `holo docker new web --image nginx@sha256:nothex` or `holo docker new web --image nginx/`
- **THEN** holo fails with an error that the image reference is invalid, and creates nothing

### Requirement: Keep the rest of an override file

An edit flag SHALL change only the lines of the entries it sets or removes, and the `labels:` or `environment:` line it adds or removes. Every other line SHALL stay byte for byte, comments included, and a comment after a replaced value SHALL stay. A new line SHALL use the file's line end, and SHALL go after the last line of its block, including a deeper line that looks like a comment. Block-scalar bodies, flow punctuation, and `#` comments containing `:` SHALL NOT confuse key scanning.

#### Scenario: Comments survive

- **GIVEN** `compose.local.yml` holds comments and the label `a`
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the file holds the same comments, the label `a` on its own line as before, and the label `b` after it

#### Scenario: Comment on a replaced entry

- **GIVEN** `compose.local.yml` holds the line `      a: "1" # why`
- **WHEN** the user runs `holo docker override web --label a=2`
- **THEN** that line becomes `      "a": "2" # why`

#### Scenario: Block scalar with a line like a comment

- **GIVEN** the service `web` ends with `command: |`, whose last line is `      # still the command`
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the `labels:` key goes after that line, and the command keeps it

#### Scenario: Block scalar body containing a YAML anchor or tag token

- **GIVEN** `compose.local.yml` has a service `web` with a literal block scalar `command: |` containing `&foo` or `!bar` in its body
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo treats the scalar body as literal text, adds the label cleanly, and preserves the scalar unchanged

#### Scenario: Comment with colon after a plain key

- **GIVEN** `compose.local.yml` contains an entry `      KEY # note: keep` or a flow collection `[a, b]` inside the service
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo does not treat `: keep` inside the comment as a mapping colon or fail on valid flow punctuation

#### Scenario: CRLF line ends

- **GIVEN** `compose.local.yml` ends its lines with CRLF
- **WHEN** the user runs `holo docker override web --label b=2`
- **THEN** the new line ends with CRLF too

#### Scenario: Block scalar that ends with a line of spaces

- **GIVEN** the service `web` ends with `command: |`, whose last line holds only spaces, more than the command's other lines
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** the `labels:` key goes after that line, and the command keeps it

### Requirement: Check after an edit flag

After an edit flag writes the file, holo SHALL validate the stack as `holo docker config` does. holo SHALL log edit completion (`✓ set` / `✓ removed`) only after save and validation succeed. When validation fails, holo SHALL restore the file it changed, or remove the file it created, while the file is still what holo wrote. Then it SHALL validate the stack again in the same way, so the generated `.compose.auto*.yml` match the file as it is, and fail.

#### Scenario: The change breaks the stack

- **GIVEN** `web` has no `compose.local.yml`, and Compose rejects the stack only with the new label
- **WHEN** the user runs `holo docker override web --label a=1`
- **THEN** holo removes `web/compose.local.yml`, does not print `✓ set`, logs that it checks the stack again without the change, and fails with an error that the change makes the stack's configuration invalid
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

### Requirement: Show managed containers

`holo docker ps [<stack>...]` SHALL query `docker ps -a --filter label=holo.managed=true` once without writing generated files or taking a stack lock. For selected stacks in order, it SHALL print aligned rows on stdout with service address, container name, state, and status, sorted by service and container name within each stack. Containers whose `working_dir` label names another existing folder SHALL be excluded. When none match, stdout SHALL stay empty and stderr SHALL note it.

#### Scenario: Containers across stacks

- **GIVEN** the registered stacks `infra` and `apps` have running managed containers `caddy` and `web`
- **WHEN** the user runs `holo docker ps`
- **THEN** stdout lists `infra/caddy` before `apps/web` with their container name, state, and status aligned in columns
- **AND** holo writes no `.compose.auto*.yml` files

#### Scenario: Container from another existing stack directory with the same name

- **GIVEN** `apps` is registered at `/srv/apps`, `/srv/old/apps` still exists, and a managed container carries `com.docker.compose.project=apps` and `com.docker.compose.project.working_dir=/srv/old/apps`
- **WHEN** the user runs `holo docker ps apps`
- **THEN** holo does not attribute that foreign container to `/srv/apps`

#### Scenario: Moved stack directory

- **GIVEN** `apps` is registered at `/srv/apps`, `/srv/old/apps` no longer exists, and a managed container carries `com.docker.compose.project=apps` and `com.docker.compose.project.working_dir=/srv/old/apps`
- **WHEN** the user runs `holo docker ps apps`
- **THEN** holo attributes the container to `apps`

#### Scenario: Named single stack

- **GIVEN** the registered stacks `infra` and `apps` both have managed containers
- **WHEN** the user runs `holo docker ps apps`
- **THEN** stdout lists only the containers of `apps`, without a `apps/` prefix

#### Scenario: No matching containers

- **GIVEN** a registered stack `apps` has no managed containers
- **WHEN** the user runs `holo docker ps apps`
- **THEN** stdout is empty and stderr notes that no containers were found
