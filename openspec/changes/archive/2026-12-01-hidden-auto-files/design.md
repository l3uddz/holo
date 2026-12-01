# Design

## Context

`holo-docker` builds the Compose command from file names in `compose.rs`,
`labels.rs` and `ingress.rs`. `deploy.rs` generates the files for deploy and
configuration commands. It also takes the snapshot used by deploy and Access
checks.

## Goals / Non-Goals

Migrate generated files at their existing entry point. Keep generation and
rollback out of the terminal overview and service listing.

## Decisions

- Change the three file name constants. Keep the command builder's file
  order and working directory.
- In `deploy.rs`, identify the old paths once for both cleanup and the
  snapshot. Use file metadata that identifies a link as a link, so
  migration only removes regular files.
- In `files.rs`, snapshot the bytes so rollback can restore a former
  file even if its contents are not valid UTF-8.
- In `holo-backup`, extend `config_archive.rs` to recognise the hidden
  form of the existing generated-file pattern.

## Risks / Trade-offs

A deployment can be refused after it has migrated the files. Capture the
former regular files before generation so the existing refusal path can
restore them. Keep file contents out of logs and error messages.

## Migration Plan

Generation removes the three former regular files on the next `up`, `down`
or `config`. The upgrade notes describe this automatic step.
