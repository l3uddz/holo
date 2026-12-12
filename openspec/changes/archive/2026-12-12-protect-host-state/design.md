# Design

## Context

Several commands discover files or start processes long before the step that can replace data or return control to the terminal. Existing safeguards cover nearby cases. The fixes extend those safeguards at the point where each command has enough information to decide.

## Goals / Non-Goals

Keep each guard local to the command that needs it. Preserve supported layouts, saved formats, child arguments and exit codes. Leave the remote retention policy, backup snapshot semantics and plugin installation transaction unchanged.

## Decisions

1. In `holo-backup` restore planning in `restore.rs`, compare each app's live destination with the active configuration directory and the config and env entries, including resolved targets. Protect both an entry under the app and a link elsewhere pointing into the app. Include the paths of `locks/`, `backup.lock`, the hidden config lock and the `backup-stopped` recovery journal beside the configuration, even when the app would occupy one of these paths directly. Reuse the paths owned by `holo-config`, `holo-docker` and `stops.rs`. Protect the resolved stack lock folder if it is a link. Check containment in one direction so that a config directly in the data directory allows sibling apps. Run this for every selected app, even when a full restore skips an identical file. Checking only planned config writes misses app-only restores.
2. In `holo-backup`, mask exclusions in the preview in `run.rs` and the helper command rendered in `helper.rs` with the same config masking used in `inspect.rs`. In `rules.rs`, report the source and a safe reason or pattern position without forwarding a parser error containing the glob. This also works in the helper without loading secrets. Keep the original arguments and manifest rules for matching. Never print resolved Compose output.
3. In `holo-update`, take the device and inode from the directory metadata already read in `plugins.rs` before opening the record. Carry that identity through discovery to the existing check in `update.rs`. Sampling it after a previous download pairs an old record with a new directory. The backup lock covers only commands sharing that lock.
4. In `holo-docker`, keep the required-link check in deployment discovery in `stack.rs`, including the empty-stack decision in `lib.rs` and validation in `deploy.rs`. Use the link metadata to distinguish deletion from a missing target. Preserve disabled services, optional overrides, `down` and staged restore discovery. A global strict lookup would reject valid staged relative links.
5. In `holo-docker` ingress planning in `ingress.rs` and `deploy.rs`, compare the keys the plan will declare with the stack's own declared networks before the ingress override. Fail before writing ingress or deploying. A blanket ban would reject keys on stacks where holo never uses them. Match the treatment of link network keys.
6. In `holo-tui` use the existing special handling in `runner.rs` for restart. Its Docker process has its own group. A second catchable signal lets holo kill that group. Retain the bounded wait on shutdown.
7. In `holo` plugin execution in `plugin.rs` and `holo-docker` passthrough in `ops.rs`, use `holo-sys` conditional defaults from `signals.rs` around the child wait, sharing the small signal guard where useful. Suppress only SIGINT and SIGQUIT in the parent. Keep the foreground group and restore defaults on every return. Ignoring the signals across exec would change child behaviour, and replacing holo with the child would lose exit code conversion.
8. In `holo-docker` convention checks in `conventions.rs`, use the existing Compose unescape operation once before comparing paths, inspecting sockets and formatting warnings. Apply it only to resolved bind sources.

Keep production functions below cognitive complexity 10. Return errors with context and keep diagnostics free of stored values. Use the existing workspace dependencies and test fixtures.

## Risks / Trade-offs

- Path and directory checks cover the observed substitutions. They cannot prevent every filesystem change after the final check.
- An interrupted child may take time to clean up. Parent-only SIGINT or SIGQUIT does not forward the signal to the group. Leave SIGHUP and SIGTERM unchanged.
- Stopping the Docker client cannot undo work already accepted by the daemon. Check the client process lifetime in terminal tests.

## Migration Plan

Give recovery steps in the command errors and on the relevant pages. Restore the missing target or remove the broken link deliberately. Rename a conflicting stack network key and its references while keeping its Docker network name. Move active configuration outside any app that will be replaced. No stored data needs conversion. A rollback uses the previous binary and leaves these repairs valid.
