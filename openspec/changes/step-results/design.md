# Design

## Context

- **Bind mounts.** `Deployment::prepare_host` in `crates/holo-docker/src/deploy.rs` logs `step!("ensuring bind-mount paths under … exist")` and calls `mounts::ensure`. `ensure` walks the bind sources in byte order. It skips a path that exists, and for each missing directory it logs `step!("creating …")` and creates it with mode `0750` (#25).
- **Images.** `images::remove_replaced` logs `step!("removing images the stack replaced")`, chooses the images, and calls `remove`, which logs `done!("removed image …")` for each success.

See proposal.md for the problem.

## Goals / Non-Goals

**Goals:** both steps close with one result line, and their details sit under them, as Docker's lines do under `→ pulling images`.

**Non-Goals:** see proposal.md.

## Decisions

### 1. `mounts::ensure` decides first, then creates

`ensure` first maps each bind source to the path to check:
- the source itself when it exists;
- otherwise the directory to create: the source, or its parent for a file mount.

It removes duplicates, then looks at every path before it creates any. So a directory created as the parent of another does not show up as `exists` later in the same run.

It returns a small report: the created and the existing paths, in byte order. Logging stays in one place:
- `ensure` logs each detail line as it goes, so a failure still shows what came before it;
- `prepare_host` logs the step before the call and the closing `done!` from the counts.

When `bind_sources` is empty, `prepare_host` logs only `note!("no bind-mount paths under …")`.

The `exists  ` text has two spaces, so the paths line up with those of `created `.

Alternative: keep checking path by path while creating. Rejected: whether a path shows as `created` or `exists` would then depend on the byte order of the sources.

### 2. `images::remove` counts

`remove` logs `detail!("removed image <short ID>")` for each confirmed removal and returns the count. `remove_replaced` closes the step:
- `done!("removed {n} replaced image(s)")` when `n > 0`;
- `note!("no replaced images to remove")` when it is 0, also when every removal failed. Each failure stays at `debug`, as today.

The `Keep` path keeps its warning or note, which closes the step.

### 3. Tests

- **Unit tests in `mounts.rs`:**
  - the report lists created and existing paths once;
  - a parent created for a source is not reported as existing for a file source in it, in either byte order;
  - an existing file source is reported as the file.
- **Unit tests in `images.rs`:** the count that `remove` returns, with a fake `Docker` where one removal fails, if the module's tests can do that. Otherwise the end-to-end test covers it.
- **End-to-end tests:**
  - `cli.rs`: the lines of the bind-mount step with one created and one existing path, and the note without bind mounts in `data_dir`;
  - `images.rs`: `    removed image …` under the step, then `✓ removed 1 replaced image(s)`, and `· no replaced images to remove` when nothing was replaced;
  - the existing assertions on `removed image` and `creating` are updated.

No secret is involved: the paths and image IDs are already logged today.

## Risks / Trade-offs

- [A stack with many bind mounts prints one line per path on each `up`] → One short line per path, at `info` only. `-q` hides them.

## Migration Plan

None.
