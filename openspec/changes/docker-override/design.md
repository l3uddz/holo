# Design

## Context

- `stack.rs` defines a service's directory and the `compose.local.yml` name. A regular file, or a link to one, counts as an override.
- `compose.rs` includes the override after `compose.yml` in one `path:` list, so Compose merges the two files.
- `deploy.rs` runs `holo docker config` in these steps:
  1. It removes `compose.auto.ingress.yml`, and writes `compose.auto.yml` and `compose.auto.labels.yml`.
  2. It runs `docker compose config --quiet`, with Compose's stderr inherited.
  3. With tunnel routes, it writes `compose.auto.ingress.yml` and runs the check again.
- `managed.rs` already replaces a file safely for `holo update`:
  - it opens the group directory, the service directory and the file without following links;
  - it writes a staged file next to it, and gives that file the old owner, group, mode and access ACL;
  - it checks that the old file is unchanged, swaps the files in one atomic exchange, and syncs the directory.
- The workspace has no YAML library. `compose.auto*.yml` are written as text.
- Checks with Compose v5.8.0 settle facts this design relies on:
  - A service entry that holds only comments is valid in a `path:` list.
  - A label or variable in the second file of a `path:` list wins over the same key in the first. Keys that only the first file sets stay.
  - A second file whose service name the first file lacks fails with `service "plex" has neither an image nor a build context specified`.
  - Sol's review found two more facts:
    - a plain key such as `001` is read as a number and rejected as a label key;
    - a `labels` map added next to `<<: *defaults` hides the whole inherited map, and the file still validates.

See proposal.md for the motivation.

## Goals / Non-Goals

**Goals:**

- A flag edit either applies and validates, or leaves the stack as it was. That includes `compose.local.yml` and the generated `compose.auto*.yml`. When it can't, it says which file it could not restore.
- No log line or error from holo holds a value given to `override`, a malformed flag argument, or a line of the user's file.
- The line editor is a pure text-to-text function. It is fully unit-tested, without files or `docker`.

**Non-Goals:**

- A general YAML editor. holo edits only the two maps it writes itself, and refuses every other shape.
- Checking before the write that the Compose service has the directory's name. Validation catches a missing one, and the hint explains it. A `compose.local.yml` that already defines a full service of the directory's name, next to a `compose.yml` with another name, is a valid stack. The flags then edit that service, as documented.

## Decisions

### A line editor for a small YAML subset

The new module `local_yaml.rs` in `holo-docker` takes the file's text, the service name and the list of edits. It returns the new text, or "unchanged", or an error with a line number and a reason. It accepts only this subset and refuses anything else before it changes a byte:

- **Lines.**
  - Blank lines and comment lines may sit anywhere and at any indentation. They never end a block.
  - Every other line is indented with spaces only.
  - There is no document marker (`---` or `...`).
- **The service.** There is one top-level `services:` key, with nothing after the colon but an optional comment. Under it, the service's key appears once, in plain, single-quoted or double-quoted form, at the indentation of that block's first key. Its value is empty too.
- **Inside the service block:**
  - no merge key (`<<`), anchor (`&`), alias (`*`) or tag (`!`) opens a value;
  - `labels:` and `environment:` sit at the indentation of the service's first key, each with an empty value.
- **The entries.** Each entry is one line `key: value` at one common indentation, with a plain or quoted key. Keys are compared after unquoting.
  - **Values.** A value is a double-quoted string (with escapes), a single-quoted string (with `''`), or a plain scalar without a ` #` inside. Its end is found, so a trailing ` # comment` can be kept. An unterminated quote is refused.
  - **Refused:** a list item, a block scalar, a flow collection, a line deeper than the entries (a value that continues on the next line), and a repeated key.
- **Outside the service block**, other services and top-level keys are copied byte for byte without being parsed. A block scalar elsewhere stays inside its parent key's block, because its lines are deeper.

Edits:

- **Writing.** A set writes `"key": "value"`. Both are double-quoted YAML strings: holo escapes `\`, `"` and control characters, and writes `$` as given. Replacing an entry keeps the line's indentation and its trailing comment.
- **Adding.** A missing `services:` key, service key or map goes at the end of the enclosing block, after its last line that isn't blank or a comment. It is indented two spaces per level, or with the step the file already uses. A new entry goes after the last entry of its map.
- **Removing.** An unset removes the entry's line. A map left without entries loses its key line, but comment lines stay.
- **Errors** name a line number and a reason, never the line's text, because the line may hold a secret.

Each step is its own small function (split lines, find a block, parse an entry's key and value end, render an entry, apply one edit), so each stays below a cognitive complexity of 10.

Alternatives:

- **A YAML library.** `serde_yaml` is unmaintained. `saphyr` and `serde-saphyr` parse and emit without comments. `yaml-edit` keeps comments but is young, and would be a new dependency for two maps. Rejected: every round trip through a model loses comments or formatting that the user wrote.
- **A separate file that only holo writes**, such as a third file in the `path:` list. Rejected: it changes the include layout that AGENTS.md keeps stable, and the user would have two override files to read.

### Safe file writes with a clear commit point

The directory-relative mechanics move from `managed.rs` into `files.rs`, which owns file writes. `managed.rs` keeps the header logic and uses them. Its behaviour and tests stay the same, apart from the staged name, which becomes `.<file name>.holo-<pid>-<nanos>-<n>`, so it stays hidden for both files.

- **Open.** Open the group directory, the service directory and the file without following links. For a regular file, record its identity (device and inode), bytes, owner, group, mode and ACL. A link anywhere on that path is refused, with the reason. The editor form covers linked files and directories.
- **Stage.** Stage a file with mode `0600`, write it, give it the owner and group, then the ACL, and only then the final mode. Then sync it. The staged file is never more open than the final one.
- **Replace.**
  1. Check that the file still has the identity, bytes, owner, group and mode that holo read.
  2. Swap it in with an atomic exchange.
  3. If the displaced file isn't the one read, swap back and fail.
  4. Where the filesystem can't exchange, fall back to a rename after the last check, as today.
- **Create.** Publish the staged file with `renameat2(RENAME_NOREPLACE)`, so a file that appeared meanwhile is never replaced. Where that flag is unsupported, publish with `linkat`, which also fails on an existing name, then remove the staged name. The default mode is `0666` minus the umask.
- **Remove.** Remove a file only when it still has the identity and bytes of a version that holo wrote.
- **Commit point.** Each call either fails before publication, in which case the staged file is removed and the target is untouched, or returns the published version's identity and bytes. A failed directory sync after publication is returned beside that version, not as a failure. `holo update` turns it into its error, as before. `override` warns that the file is in place but may not survive a crash, and goes on to validate, so the rollback still applies.

Alternative: `files::write_atomic`. Rejected: it gives an existing file a new owner and the umask's mode. Issue #28 notes that values may be secrets, so a `0600` file must stay `0600`.

### The command module

The new module `overrides.rs` owns `holo docker override`. The name `override` is a Rust keyword, so the module is named `overrides`.

- **The subcommand.** `lib.rs` adds it with `service` and four repeatable flags: `--label`, `--env`, `--unset-label` and `--unset-env`. clap takes each value as a plain string, so it never echoes one in a parse error. The subcommand joins the single-stack commands that reject `--all`. It finds the service with `Stack::find`.
- **Argument checks.** `overrides.rs` splits `KEY=VALUE` at the first `=`. It validates the keys and refuses a key given twice before it reads the file. An error names the flag and, for a bad key, the key, never the value or the whole argument.
- **Hints.** They name the service by its id, with the stack option from the command line: `--stack <name>`, `--dir <path>`, or none when the stack came from the current directory.
- **The flag form:**
  1. Open the file through `files.rs`.
  2. Apply the edits. If the result is unchanged, log `no change` and stop.
  3. Take a snapshot of the generated files: for each of `compose.auto.yml`, `compose.auto.labels.yml` and `compose.auto.ingress.yml`, its bytes or its absence.
  4. Replace or create the file, and keep the published version.
  5. Validate. If it fails, roll back, as described below.
- **The editor form:**
  1. If the file is missing, create the skeleton and keep its version. Otherwise read its bytes, following a link, without blocking on a FIFO, and checking the type on the descriptor.
  2. Run the editor as `sh -c '<editor> "$1"' sh <path>`, with the terminal inherited. This is how git runs `GIT_EDITOR`, so a value like `code --wait` works. The value is trusted shell text from the user's environment. holo tries `VISUAL`, then `EDITOR`, skipping an empty value, then `vi`.
  3. When the editor exits, look at the path again, as the spec lists. A skeleton is removed only while it is still the version holo created. An editor that saves through a rename makes a new file, which holo reads as an edit.
  4. A non-zero exit of the shell or the editor skips validation. Its error names the variable, not its value.
- **Validation** is `Deployment::new(stack, config).config()`, which is exactly `holo docker config`. For a disabled service, holo warns first.

### Rollback after a failed flag edit

When validation fails, `overrides.rs` takes these steps, and goes on to the next one even if one fails:

1. **The file.** It restores the old bytes with a replace, or removes the file it created, but only while the file is still the published version. A later edit by someone else is kept and reported.
2. **The generated files.** It puts each one back from the snapshot with `files::write_atomic`, or removes it if it was missing.
3. **The error.** On success, it fails with `the stack's configuration is invalid, so holo left compose.local.yml as it was`, plus the hint about the directory's service name. Otherwise it names each file it could not restore, and says to run `holo docker config` once the file is fixed.

The generated files are derived. Any later `holo docker` command writes them again, so restoring them only keeps a direct `docker compose` run working in between.

Validation covers the whole stack, so a stack that is already invalid, for example one missing `TUNNEL_TOKEN`, rejects every flag edit until it is fixed. That is deliberate. Such a stack can't deploy either, and Compose's error names the problem. The README says to run `holo docker config` first when an override is refused.

Alternative: keep the edit and only report the failure, as the editor form does. Rejected for flags: a one-line command that leaves a broken file behind is worse for a user without an agent. The editor form keeps the edit because the user wrote it by hand and would otherwise lose it.

### Logs and secrets

- **`info!`:**
  - one line for each change, with the key and the service id: `set label holo.ingress of app/web`, `removed variable TZ of app/web`;
  - `label a is not set in app/web/compose.local.yml`;
  - `no change`;
  - then the lines of `config`, and `run holo docker up to apply`.
- **`debug!`:** the name of the editor variable used, and the file path.
- **Never logged:** values, whole flag arguments, the file's text and line contents. `docker compose config` output stays unprinted, as in `config`.

**Compose's stderr passes through**, as `holo docker config` passes it today. Sol's review noted that Compose prints the message of a `${NAME:?message}` that fails, and that its errors can quote a value. This is accepted, for two reasons:

- The user needs Compose's error to fix the file. In the flag form, the rollback has already removed the edit that caused it.
- Hiding it only in `override` would make the two commands disagree.

Compose's stderr goes to the user's own terminal, like `holo docker config`. Changing what holo prints from Compose is a separate decision for both commands, with its own issue.

## Risks / Trade-offs

- **The line editor misreads a file inside the subset.** → The subset excludes every YAML feature that changes what a key means: merge keys, anchors, aliases, tags, flow collections and multi-line values. Validation and the rollback are a second net. Unit tests cover each refusal with the bytes unchanged, and every case of the subset.
- **A user expects `--unset-label` to remove a label that `compose.yml` sets.** → The command logs that the key isn't set in `compose.local.yml`. The help and the README say to set it to another value instead, or to use `!reset` in the editor form.
- **A value holds a secret, and `compose.local.yml` is plain text.** → The README says to store secrets with `holo env set` and reference them as `${NAME}`. holo keeps an existing file's mode.
- **Two holo commands edit the same file at once.** → The replace and the rollback check the version, and leave a foreign change alone. Locking stays with #23.
- **The editor opens a GUI that returns at once.** Without `--wait`, the file is unchanged when holo checks it. → The README names `code --wait` as the example. holo logs `no change`, so the user sees what happened.
- **A linked stack layout.** Flags refuse a linked group or service directory, which deployment accepts. → The error says to use the editor form, which follows links.

## Migration Plan

Nothing to migrate. Existing `compose.local.yml` files deploy as before, and holo writes one only when the user runs the command. To roll back holo, the files it wrote stay valid Compose.
