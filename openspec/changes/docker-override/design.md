# Design

## Context

- `stack.rs` defines a service's directory and the `compose.local.yml` name. A regular file, or a link to one, counts as an override.
- `compose.rs` includes the override after `compose.yml` in one `path:` list, so Compose merges the two files.
- `deploy.rs` runs `holo docker config`. It generates the Compose files, then runs `docker compose config --quiet`, and runs it again with tunnel routes when there are any.
- `managed.rs` already replaces a file safely for `holo update`:
  - it opens the service directory and the file without following links;
  - it writes a staged file next to it, and gives that file the old owner, group, mode and access ACL;
  - it checks that the old file is unchanged, swaps the files in one atomic exchange, and syncs the directory.
- The workspace has no YAML library. `compose.auto*.yml` are written as text.
- Two checks with Compose v5.8.0 settle facts this design relies on:
  - A service entry that holds only comments is valid in a `path:` list.
  - A label or variable in the second file of a `path:` list wins over the same key in the first. Keys that only the first file sets stay.

  The same check showed that a second file whose service name the first file lacks fails with `service "plex" has neither an image nor a build context specified`.

See proposal.md for the motivation.

## Goals / Non-Goals

**Goals:**

- A flag edit either applies and validates, or leaves the stack exactly as it was, including the generated `compose.auto.yml`.
- No log line, error or output holds a value given to `override`, or a line of the user's file.
- The line editor is a pure text-to-text function. It is fully unit-tested, without files or `docker`.

**Non-Goals:**

- A general YAML editor. holo edits only the two maps it writes itself, and refuses every other shape.
- Detecting that a service directory's Compose service has another name before writing. Validation finds it, and the rollback undoes the write.

## Decisions

### A line editor for two maps, not a YAML library

The new module `local_yaml.rs` in `holo-docker` takes the file's text, the service name and the list of edits. It returns the new text, or "unchanged", or an error with a reason and a line number. It works on indentation:

- **The service.** It finds the top-level `services:` key. Under it, it finds the service's key in plain or quoted form, at the indentation of that block's first key.
- **The maps.** Under the service, it finds `labels:` and `environment:` at the indentation of the service's first key. Each must have nothing after the colon but an optional comment.
- **The entries.** Each entry must be one line `key: value` at one common indentation, with a plain, single-quoted or double-quoted key. holo compares keys after unquoting them.
- **What it refuses:**
  - a list item;
  - a value that starts a block scalar, flow collection, tag, anchor or alias;
  - a line deeper than the entries, which would be a value that continues on the next line;
  - a repeated key;
  - tabs in the indentation;
  - a document marker (`---` or `...`).
- **What it adds.** A missing `services:` key, service key or map goes at the end of the enclosing block. It is indented two spaces per level, or with the step the file already uses.
- **What it writes.** A new or changed entry is written as `key: "value"`. A key that holds only letters, digits, `.`, `-`, `_` and `/` is written plain, which every valid key does. The value is a double-quoted YAML string: holo escapes `\`, `"` and control characters, and writes `$` as given.
- **What it never touches.** Lines outside the edited entries and the map keys it adds or removes are copied byte for byte. That includes block scalars elsewhere, because their lines are deeper than their parent key and stay inside its block.
- **Errors** name a line number and a reason, never the line's text, because the line may hold a secret.

Each step is its own small function (find a block, parse an entry, render an entry, apply one edit), so each stays below a cognitive complexity of 10.

Alternatives:

- **A YAML library.** `serde_yaml` is unmaintained. `saphyr` and `serde-saphyr` parse and emit without comments. `yaml-edit` keeps comments but is young, and would be a new dependency for two maps. Rejected: every round trip through a model loses comments or formatting that the user wrote.
- **A separate file that only holo writes**, such as a third file in the `path:` list. Rejected: it changes the include layout that AGENTS.md keeps stable, and the user would have two override files to read.

### Safe file writes are shared

The directory-relative mechanics move from `managed.rs` into `files.rs`, which owns file writes:

- **Opening.** Open a file in a directory without following links, and read a regular file with its identity, owner, group, mode and ACL.
- **Replacing.** Stage, keep the attributes, check, exchange, and sync, as today.
- **Creating.** Create a new file with `O_EXCL`, so a file that appears meanwhile is never overwritten.
- **Removing.** Remove a file only if it is still the one holo wrote.

`managed.rs` keeps the header logic, and its tests and behaviour stay the same. The staged name becomes `.<file name>.holo-<pid>-<nanos>-<n>`, so it stays hidden for both files.

Alternative: `files::write_atomic`. Rejected: it gives an existing file a new owner and the umask's mode. Issue #28 notes that values may be secrets, so a `0600` file must stay `0600`.

### The command module

The new module `overrides.rs` owns `holo docker override`. The name `override` is a Rust keyword, so the module is named `overrides`.

- **The subcommand.** `lib.rs` adds it with these arguments:
  - `service`;
  - `--label`, `--env`, `--unset-label` and `--unset-env`, each repeatable. `KEY=VALUE` is split at the first `=`, and a missing `=` is a clap error.

  The subcommand joins the single-stack commands that reject `--all`. It finds the service with `Stack::find`.
- **Key checks.** `overrides.rs` validates the keys and refuses a key given twice before it reads the file.
- **The flag form:**
  1. Read the file through `files.rs`. A link or other non-regular file is an error that points to the editor form.
  2. Apply the edits. If the result is unchanged, log that and stop.
  3. Write the file with replace or create.
  4. Validate.
- **The editor form:**
  1. If the file is missing, create the skeleton with `O_EXCL`. Otherwise read its bytes.
  2. Run the editor as `sh -c '<editor> "$1"' sh <path>`, with the terminal inherited. This is how git runs `GIT_EDITOR`, so a value like `code --wait` works. holo tries `VISUAL`, then `EDITOR`, skipping an empty value, then `vi`. The editor opens the path, so a linked file is edited through its link.
  3. When the editor exits, compare the bytes:
     - A skeleton that is still unchanged is removed.
     - An unchanged file means nothing to do.
     - Otherwise, validate.
  4. A non-zero exit skips validation. Its error names the editor variable, not its value.
- **Validation** is `Deployment::new(stack, config).config()`, which is exactly `holo docker config`. For a disabled service, holo warns first.

### Rollback after a failed flag edit

The flag form keeps the old bytes, or remembers that it created the file. When validation fails:

1. It replaces the file with the old bytes, keeping the attributes, or removes the file it created.
2. It generates the stack's Compose files again through a new `Deployment::regenerate`, which runs the same generate step as `config`, so `compose.auto.yml` no longer names a removed override.
3. It fails with `the stack's configuration is invalid, so holo left compose.local.yml as it was`, and with a hint to edit the file with `holo docker override <service>` if `compose.yml` names its service differently.

Validation covers the whole stack. So a stack that is already invalid, for example one missing `TUNNEL_TOKEN`, rejects every flag edit until it is fixed. That is deliberate. Such a stack can't deploy either, and `holo docker config` names the problem.

Alternative: keep the edit and only report the failure, as the editor form does. Rejected for flags: a one-line command that leaves a broken file behind is worse for a user without an agent. The editor form keeps the edit because the user wrote it by hand and would otherwise lose it.

### Logs and secrets

- **`info!`:**
  - one line for each change, with the key and the service id: `set label holo.ingress of app/web`, `removed variable TZ of app/web`;
  - `label a is not set in app/web/compose.local.yml`;
  - `no change`;
  - then the lines of `config`, and `run holo docker up to apply`.
- **`debug!`:** the editor command's program name and the file path.
- **Never logged:** values, the file's text and line contents. `docker compose config` output stays unprinted, as in `config`.

Compose's own error on stderr is passed through, as `holo docker config` does today.

## Risks / Trade-offs

- **The line editor misreads an unusual but valid file.** For example, a key in the service block that holds a flow map over several lines. → The editor only adds lines inside blocks it found, and refuses what it doesn't understand. Validation and the rollback catch a wrong result. Unit tests cover each refusal, and a file holo wrote itself.
- **A user expects `--unset-label` to remove a label that `compose.yml` sets.** → The command logs that the key isn't set in `compose.local.yml`. The help and the README say to set it to another value instead, or to use `!reset` in the editor form.
- **A value holds a secret, and `compose.local.yml` is plain text.** → The README says to store secrets with `holo env set` and reference them as `${NAME}`. holo keeps an existing file's mode.
- **Two holo commands edit the same file at once.** → The exchange in `files.rs` finds a file that changed before the commit and fails. Locking stays with #23.
- **The editor opens a GUI that returns at once.** Without `--wait`, the file is unchanged when holo checks it. → The README names `code --wait` as the example. holo logs `no change`, so the user sees what happened.

## Migration Plan

Nothing to migrate. Existing `compose.local.yml` files deploy as before, and holo writes one only when the user runs the command. To roll back holo, the files it wrote stay valid Compose.
