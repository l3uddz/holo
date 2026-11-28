# Design

## Context

`crates/holo-docker` finds services in `stack.rs`: a service is a directory under `core/` or `app/` with a `compose.yml`, and a regular `.disabled` file turns it off. `compose.rs` renders `compose.auto.yml`, with one `include` line per enabled service, and `deploy.rs` logs one debug line per include. Compose's `include` accepts either a path or an entry with a `path` list. For a list, Compose merges the files in order, and relative paths resolve from the directory of the first file. A check with Compose v5.8.0 confirmed both points, and also that `labels: !reset {}` in the second file clears the first file's labels while `compose.auto.labels.yml` still adds holo's labels. See proposal.md for the motivation.

## Goals / Non-Goals

**Goals:**

- Keep the generated file byte-identical for every service that has no local override, so the existing rendered-output assertions in `compose.rs` and `crates/holo/tests/cli.rs` stay valid without edits.
- Keep detection the same kind of check as `.disabled`: a regular file in the service directory.

**Non-Goals:**

- Listing the override in `holo docker ls`. Its stdout format stays as it is, and the debug log is enough for now.
- Generating, validating, or creating `compose.local.yml`.

## Decisions

### The service knows whether it has a local override

`stack.rs` owns the service layout, so it gains the `compose.local.yml` file name next to `SERVICE_FILE`, and `Service` gains a method that returns the override's path relative to the stack root when the file is regular. Callers do not build the file name themselves.

Alternative: check for the file inside `compose.rs`. Rejected, because the layout would then be defined in two modules.

### One include entry with a `path` list

`compose.rs` renders a service with an override as a block entry:

```yaml
  - path:
      - ./app/web/compose.yml
      - ./app/web/compose.local.yml
```

and every other service as the line it uses today. Block style matches the rest of the file, and each path is written exactly as today's include lines write it. The rendering stays a small function per entry, so each function's cognitive complexity stays well below 10.

Alternatives:

- **A second `-f compose.local.yml` on the command line.** Rejected: it changes the Compose invocation, which AGENTS.md lists as stable, and it would apply at the project level, where relative paths resolve from the stack root.
- **A separate include entry for the override.** Rejected: Compose loads each include entry as its own model before it merges them. A check with Compose v5.8.0 showed that plain additions, such as a label, still merge, but `labels: !reset {}` in the second entry was silently ignored, because that entry has nothing to reset.

### File name `compose.local.yml`

Compose ignores a sibling `compose.override.yml` under `include` today. Loading that name would change how an existing stack deploys if it happens to hold one. `compose.local.yml` was not used by holo or Compose before and says what it is for. It is a common name, though, so a stack may already hold such a file for local development; see Risks.

### Logs

The existing debug line `  include <id>` becomes `  include <id> (+ compose.local.yml)` for a service with an override. No new info line is added, so the default output of `up`, `down`, and `config` does not change.

### Template comment

`scaffold.rs` adds one comment line to the template header that names `compose.local.yml` for changes on one host. holo does not create the file.

### Secrets

The change adds no secret. holo reads only whether the override exists, never its content, and it never prints `docker compose config` output, as today.

## Risks / Trade-offs

- [A stack already keeps a `compose.local.yml` in a service directory for another purpose] → holo starts to load it on upgrade. The README migration note says to rename or remove such files first, and `holo -v docker config` shows each included override before anything deploys.
- [A user creates an empty `compose.local.yml` first] → Compose accepts an empty file in a `path` list (checked with Compose v5.8.0), so the service deploys unchanged.
- [The file disappears between generation and the Compose command] → Compose then fails with its own "no such file" error. The next command regenerates `compose.auto.yml`, so the error does not persist.
- [A user expects `compose.override.yml` to work, as it does at the project level] → The README names `compose.local.yml` and says that `compose.override.yml` is not loaded for services.
- [Older Compose versions may not support `!reset` and `!override`] → These are Compose features, not holo's. The README names them with the Compose version that introduced them, confirmed from Compose's release notes during implementation.
- [A shared stack repository commits a host's `compose.local.yml` by mistake] → The README suggests a `.gitignore` entry for stacks that several hosts deploy. holo does not write a `.gitignore`.

## Migration Plan

Stacks without a `compose.local.yml` generate the same files. Stacks that hold one for another purpose follow the README migration note before they upgrade. To roll back, remove the file. The next `holo docker` command then writes the plain include line again.
