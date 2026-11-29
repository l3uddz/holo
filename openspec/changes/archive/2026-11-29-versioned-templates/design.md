# Design

## Context

See proposal.md for the motivation.

- **Templates.** `crates/holo-docker/src/scaffold.rs` has one built-in template, `Template::Dockflare`. Its text is `templates/dockflare.yml`, and `__NAME__` is its only placeholder. `create` checks the name with `is_dns_label` before it substitutes it, then writes `<group>/<name>/compose.yml` with `files::write_atomic`.
  - That writer uses a fixed `.tmp` path and `fs::write`, which follows links.
- **Deployment** merges `<group>/<name>/compose.local.yml` over `compose.yml` when it exists. The user's own changes can live there.
- **Stacks.** `Config::stacks()` lists the registered stacks. `Stack::services()` lists the services of a stack, including disabled ones, and `Service::id()` is `<group>/<name>`. A registered stack path may be a link, and deployment accepts that.
- **Updates.** `holo update` lives in `crates/holo-update/src/update.rs`. It handles holo first, then the managed plugins, and prints `--check` rows through `table::print`. A self-update renames a new binary over `install::current_exe()`.
- **Crates.** `holo-update` doesn't depend on `holo-docker` yet, and `holo-docker` doesn't depend on `holo-update`.
- **Review.** Sol reviewed the first version of this plan. Its findings are folded in below:
  - safe writes and the header rules;
  - a bounded read of the first line;
  - the hand-off, which carries the installed version;
  - the scope of `--force`;
  - the adoption steps.

## Goals / Non-Goals

**Goals:**
- A template fix, such as a newer pinned image, reaches existing services through `holo update`, with no manual steps.
- A hand edit is never lost silently, and no update writes outside the service directory it inspected.
- The template that `holo update` writes always comes from the newest holo, even when the same run updated holo.

**Non-Goals:** see proposal.md.

## Decisions

### The header

A managed file starts with one Compose comment line:

```text
# holo-template: template=dockflare version=1 service=dockflare sha256=<64 hex digits>
```

**Byte rules:**
- **The first line.** holo reads at most the first 512 bytes, up to the first LF. The header line may end in CR LF; the CR is dropped.
- **The body.** It is every byte after that LF, hashed exactly as it is. Changing the body's line endings, or dropping its trailing newline, counts as an edit.
- **Recognition.** A file is managed only when its first line starts with `# holo-template:`. A marker on a later line doesn't count, and that file is not managed.
- **Malformed.** A first line that starts with the marker but has no LF within 512 bytes is malformed.

**Fields.** There are exactly four, as `key=value`, separated by one space, in this order:
- `template`: 1 to 32 lowercase ASCII letters, digits and `-`;
- `version`: a decimal number that fits a `u32`, so `0` is allowed;
- `service`: a lowercase DNS label, checked with `is_dns_label` as `holo docker new` checks it;
- `sha256`: 64 lowercase hex digits.

Anything else is malformed. A malformed header is a failure for that service, and `--force` doesn't change that.

**Errors.** They never repeat a header's values. The fields are checked before use, so a recognized template name and version can be printed safely. A malformed header is reported with a fixed message.

**The second line** is part of the template text. It says that holo manages the file, and that the header decides how holo renders the file: the service name in it is the name holo uses. It also says that changes go in `compose.local.yml`, next to the file. That file is never touched by `holo update`.

### Template versions

`Template` gets `fn version(self) -> u32`, and Dockflare is `1`: its text as of this change. A unit test pins each template's hash next to its version:

```rust
assert_eq!((Template::Dockflare.version(), sha256(DOCKFLARE)), (1, "<hex>"));
```

When the text changes, the test fails with a message to raise the version and update the hash. That is a reminder to contributors. It can't enforce the version bump, because someone can update the hash alone. The README's contributor note says the same, and review catches the rest.

### Code layout

- **`holo-docker/src/managed.rs`** (new) has:
  - `Header { template, version, service, sha256 }`, with `parse(first_line) -> Result<Header, Malformed>` and `render(&self)`. `Malformed` carries a fixed message;
  - `fn managed(template, service) -> String`, which builds the header and the rendered body. `scaffold::create` uses it, and so do updates;
  - `fn inspect(path) -> Result<Option<Inspected>>`, described in [What each service gets](#what-each-service-gets);
  - `fn plan(&Inspected) -> Action`, which gives `Current`, `Update { from, to }`, `Edited { from, to }` or `Unknown`;
  - `fn replace(service_dir, &Inspected, contents)`, the safe write described [below](#safe-writes).
- **`holo-docker/src/scaffold.rs`** uses `managed::managed` for `Source::Template`.
- **`holo-docker/src/lib.rs`** exposes one entry point and named report fields, so `holo-docker` knows nothing about the updater's columns:

  ```rust
  pub fn update_templates(config: &Config, check: bool, force: bool) -> TemplateReport
  pub struct TemplateReport { pub services: Vec<TemplateService>, pub failed: bool }
  pub struct TemplateService { pub id: String, pub current: Option<(String, u32)>, pub status: TemplateStatus }
  pub enum TemplateStatus { UpToDate, Update(u32), Updated(u32), Edited(u32), Unknown, Failed }
  ```

  `id` is `<stack>:<group>/<name>`. `holo-update` turns these into `--check` rows.
- **`holo-update/src/update.rs`** calls it after the plugins, and folds `failed` into the exit code. `holo-update` gains a dependency on `holo-docker`, because it is the one crate that drives an update.
- **`holo-update/src/lib.rs`** adds `--force` to `UpdateArgs`. It conflicts with `--check`, and its help says that it only concerns managed template files.

### What each service gets

`update_templates` walks `config.stacks()` in name order, then each stack's services in deploy order, and handles each stack on its own:

- **A registered stack whose directory is missing** gives a `warn`, as `holo stack ls` reports it, and no failure.
- **A stack whose services can't be listed** gives an error for that stack, sets `failed`, and holo continues with the next stack.

For each service, `inspect` reads `compose.yml`:
1. **Real paths only.** holo writes only a managed file with no link in its path below the stack root, which itself may be a link: the group directory, the service directory and `compose.yml` are checked with `symlink_metadata`.
   - **Behind a link.** When one of them is a link, holo reads only the first line of the regular file it points to. A managed file there is `Failed`. An unmanaged one is left alone, so a stack that links its services keeps updating.
   - **Another file type**, such as a FIFO, is `Failed`, and holo never opens it.
2. **The marker.** It reads the first line, as [The header](#the-header) describes. Without the marker, the file isn't managed. There is no row for it, and holo reads no further, so a large or binary unmanaged file never fails the update.
3. **The rest.** For a managed file, it reads the whole file, up to 1 MiB, and records its bytes and its device and inode.

`plan` then decides:

| State | `holo update` | `holo update --force` | `--check` row |
| --- | --- | --- | --- |
| Not managed | Nothing | Nothing | None |
| Version equal or newer than this holo's, edited or not | Nothing | Nothing | `<id>  <template> <version>  up to date` |
| Older, body matches | Rewrite | Rewrite | `… -> <new>` |
| Older, body edited | Error for this service | Rewrite | `… edited` |
| Template this holo doesn't know | `warn`, nothing | `warn`, nothing | `… unknown template` |
| Malformed, a managed file behind a link, another file type, or a read error | Error for this service | Error for this service | `<id>  failed` |

- **Exit codes.** `holo update` exits with 1 when any service has an error. `--check` exits with 1 only for `failed` rows, because an `edited` row reports a pending decision, not a failure.
- **Error messages.** Each is logged as `error!("template of <id>: …")`, and holo continues.
- **An edited file.** The message says the file was changed by hand. To keep the changes, move them to `<group>/<name>/compose.local.yml` and run `holo update` again. To drop them, run `holo update --force`.
- **A rewrite** logs `updated the <template> template of <id> from <v> to <n>`. Once per stack with changes, holo says to run `holo docker up --stack <stack>`. holo runs no `docker` command.
- **Disabled services** are rewritten too, so that enabling one later deploys the current template. The `.disabled` marker and `compose.local.yml` are never touched.

### Safe writes

`managed::replace` writes the new file in the verified service directory:
1. It creates a `tempfile::NamedTempFile` in that directory, which makes a new file with a unique name.
2. It writes the contents and syncs the file.
3. It re-reads `compose.yml` and compares its device, inode and bytes with what `inspect` recorded. Any difference, such as an edit made meanwhile, is an error: the file changed while `holo update` ran.
4. It renames the temporary file over `compose.yml`.

A link put in place after `inspect` changes the device and inode, and the check in step 3 catches it. `files::write_atomic` stays as it is for holo's generated files. Replacing it is out of scope.

### Finishing with the new binary

After holo replaces itself, it carries the installed version into the new binary:
1. holo logs `running the new holo <version> to finish the update`.
2. It replaces its own process with `std::os::unix::process::CommandExt::exec`. The new process runs `install::Exe::path`, with the same arguments (`std::env::args_os().skip(1)`) and `HOLO_UPDATE_HANDOFF=<installed version>`.

Because `exec` replaces the process, the working directory, the standard streams, signals and the exit code all stay the same. If `exec` fails, it returns an error: holo was updated to `<version>`, but running it failed, so run `holo update` again.

**In the new process:**
- **Its own version matches the variable.** It skips the holo step, with no request for holo's release, and logs that holo is at `<version>`. Then it updates the plugins and the templates.
- **Its version differs, or the value isn't a version.** It fails with an error that the release's binary reports `<own version>`, not `<expected>`. That is the guard against a release whose binary reports the wrong version, and it needs no second request to GitHub.
- **`--check`** never installs, so it never hands off.
- **The variable** is not a `holo config` key, and only `holo update` reads it.

### Complexity and errors

`update_templates` is split into these functions, which keeps each below a complexity of 10:
- the loop over stacks, and the loop over services;
- `inspect`, `plan`, and the function that acts on an `Action`;
- `replace`.

Errors name the stack, the service id and the file. File contents and header values never appear in an error or a row, except a recognized template name and version.

### Tests

**Unit tests in `managed.rs`:**
- **The header:** the round trip; CRLF; a missing LF; a marker on line 2; a missing, extra or reordered field; a version that isn't a number or overflows; an invalid service name, such as one with a space or `$`; an invalid template name; an uppercase or short checksum.
- **The checksum** covers the body only. A CRLF body, and a body without its trailing newline, count as edited.
- **Each `Action`.** An equal or newer version counts as `Current`, even when edited.
- **`inspect`:**
  - an unmanaged file larger than 1 MiB, or holding invalid UTF-8, is ignored;
  - a managed file behind a linked `compose.yml`, service directory or group directory is `Failed`, and an unmanaged one behind a link is ignored;
  - a FIFO is `Failed`.
- **`replace`** refuses a file that changed after `inspect`.

**Unit tests in `scaffold.rs`:**
- the pinned template hash and version;
- `create` with `--template` writes a header that `inspect` accepts as unedited, and `--image` writes none.

**End-to-end tests in `crates/holo/tests/update.rs`:**
- **Setup.** Each test registers a stack with `holo stack add`, and writes managed files at version `0` with valid checksums. A fake `docker` on `PATH` records every call it gets.
- **An update** rewrites an unedited file and keeps its service name. It leaves `compose.local.yml` and `.disabled` unchanged, logs the `holo docker up --stack` hint, and makes no `docker` call.
- **An edited file** is refused with exit 1, while another service in the same stack is still updated. `--force` rewrites it.
- **`--check`** prints the rows for:
  - an older file and an equal one;
  - an edited file, which exits with 0;
  - an unknown template;
  - a malformed file, which exits with 1.

  It writes nothing. `--check --force` is a usage error.
- **Unmanaged and missing:** a file without a header is left alone. A registered stack whose directory is missing only warns. A second stack is still updated after the first stack fails to list its services.
- **The hand-off.** It is tested in two parts, because the archive's binary is a script:
  - **Before `exec`.** A self-update installs a script that records its arguments and `HOLO_UPDATE_HANDOFF`, and exits with 3. `holo update -v --force` exits with 3, and the script recorded `-v update --force` and `99.0.0`.
  - **After `exec`.** The built holo run with `HOLO_UPDATE_HANDOFF=<its own version>` sends no request for holo's release, and rewrites a managed template.
  - **Mismatch.** With `HOLO_UPDATE_HANDOFF=99.0.0`, it fails with the wrong-version error and installs nothing.

**In `crates/holo/tests/cli.rs`:** `holo docker new --template dockflare` writes the header line.

## Risks / Trade-offs

- **The user edits the managed file anyway** → `holo update` refuses with a clear way out, and `--force` exists. The second line of the file and the README say where changes go.
- **The hand-off executes a binary that was just downloaded** → it is the binary holo just installed after its checksum check, and the one the user runs next anyway.
- **A template change that needs a migration**, such as a renamed service → a new version can't migrate data. The README asks template changes to stay compatible, and to describe any needed manual step in the release notes.

## Migration Plan

The only managed template doesn't exist on a real host yet: the test host will be set up from `v0.1.0`. To adopt a service that was created earlier with `--template` and has no header, the README gives these steps. They replace only `compose.yml`:
1. Move your changes from `compose.yml` to `compose.local.yml`, and keep a copy of `compose.yml`.
2. Generate the managed file in a scratch stack, with its own config, so that no registered stack's names get in the way:

   ```sh
   mkdir -p /tmp/adopt/core
   HOLO_CONFIG=/tmp/adopt/config.toml holo docker new --dir /tmp/adopt core <name> --template dockflare
   ```
3. Copy `/tmp/adopt/core/<name>/compose.yml` over the service's `compose.yml`, then delete `/tmp/adopt`.

`.disabled`, `compose.local.yml`, other files of the service, and its data in `data_dir` stay as they are.
