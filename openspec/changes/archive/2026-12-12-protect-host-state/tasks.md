# Tasks

Use one commit per task. Include relevant page and agent topic updates with each fix. Exercise the CLI with the existing fake programs and isolated paths. Show regression failures before each fix and passing results afterwards.

## 1. Host files and stored values

- [x] 1.1 Protect live configuration in restore planning. Cover direct and linked paths, dry runs, discard, an unchanged full restore, a collision with the stack lock folder or journal, and a safe sibling in unit and backup CLI tests. Update the backup page. `fix(restore): protect live configuration during app replacement`
- [x] 1.2 Mask exclusions in backup previews and helper logs and keep raw globs out of parser errors. Test valid and invalid rules, output and actual exclusion in backup CLI and unit tests. Update the backup page. `fix(backup): mask stored values in exclusion diagnostics`
- [x] 1.3 Carry the original plugin directory identity into installation. Test replacement during an earlier download in the update CLI suite, preserving both replacement files and the existing lock tests. Update the update page. `fix(update): check plugin identity from initial discovery`

## 2. Deployment

- [x] 2.1 Reject broken required service links before generation or empty-stack handling. Test up and config, preserved files, disabled and optional links, intentional removal, down and staged restore. Update deployment guidance. `fix(docker): reject dangling service compose links before deployment`
- [x] 2.2 Refuse only ingress keys the plan would overwrite. Test both keys, unaffected routes and no deployment on collision in planning and CLI tests. Update the routes page. `fix(docker): prevent ingress from taking over stack network keys`
- [x] 2.3 Decode bind paths in convention checks. Test covered paths, sockets and literal paths in warnings using unit and CLI tests. Update the deployment page. `fix(docker): check literal bind paths in mount warnings`

## 3. Terminal commands

- [x] 3.1 Give restarts the deployment cancellation path. Extend terminal tests in `crates/holo/tests/cli.rs` to check both process groups on double interrupt and terminal loss. Update the TUI page. `fix(tui): stop the docker client when cancelling a restart`
- [x] 3.2 Wait for foreground plugins, logs and exec on SIGINT and SIGQUIT. Test cleanup and actual exit codes in isolated groups in `crates/holo/tests/cli.rs`. Keep signal-death coverage and update plugin and service guidance. `fix(cli): wait for foreground children on terminal interrupts`

## 4. Integration

- [x] 4.1 Sync the eight delta specs into the current specs, verify their scenarios and run `openspec validate --all --strict`. Include the completed change in the same commit. `docs(openspec): sync host safeguard specs`

## Workflow follow-up

- After all tasks are complete, run `openspec archive protect-host-state --yes --skip-specs` and `openspec validate --all --strict` before committing the specs. Finish with `mise run ci`.
