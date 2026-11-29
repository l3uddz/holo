# Design

## Context

See proposal.md for the motivation.

- `crates/holo-docker/src/scaffold.rs` has one built-in template, `Template::Dockflare`. Its text is `templates/dockflare.yml`, and `__NAME__` is its only placeholder. `create` writes `<group>/<name>/compose.yml` with `files::write_atomic`.
- Deployment merges `<group>/<name>/compose.local.yml` over `compose.yml` when it exists. The user's own changes can live there.
- `Config::stacks()` lists the registered stacks. `Stack::services()` lists the services of a stack in deploy order, and `Service::id()` is `<group>/<name>`.
- `holo update` lives in `crates/holo-update/src/update.rs`. It handles holo first, then the managed plugins, and prints `--check` rows through `table::print`. A self-update writes a new binary over `install::current_exe()`.
- `holo-update` doesn't depend on `holo-docker` yet. `holo-docker` doesn't depend on `holo-update`.

## Goals / Non-Goals

**Goals:**
- A template fix, such as a newer pinned image, reaches existing services through `holo update`, with no manual steps.
- A hand edit is never lost silently.
- The template that `holo update` writes always comes from the newest holo, even when the same run updated holo.

**Non-Goals:** see proposal.md.

## Decisions

### The header

The first line of a managed file is one Compose comment:

```text
# holo-template: template=dockflare version=1 service=dockflare sha256=<64 hex digits>
```

- **`template`** is the template's `--template` name.
- **`version`** is its number in this holo.
- **`service`** is the name that replaced `__NAME__`. The service could be moved to another directory, so holo reads the name from here rather than from the path.
- **`sha256`** covers every byte after the header line's newline, which is the rendered template.

The second line is the human explanation, and it is part of the template text: the file is managed, and changes go in `compose.local.yml`. Comments elsewhere in the template keep explaining the setup.

The header is written by code, not by the template file, so the template text holds no checksum of itself. The format is parsed strictly:
- the line must start with `# holo-template: `;
- it must hold exactly these four `key=value` fields, in this order;
- the version must be a decimal number;
- the checksum must be lowercase hex.

A file whose first line starts with `# holo-template:` but doesn't parse is an error for that service. A file without the prefix isn't managed, and is ignored.

### Template versions

`Template` gets `fn version(self) -> u32`, and Dockflare is `1`: its text as of this change. A unit test pins each template:

```rust
assert_eq!((Template::Dockflare.version(), sha256(DOCKFLARE)), (1, "<hex>"));
```

When someone changes the template text, the test fails with a message that says to raise the version and update the hash. A changed template can't ship under an old version, and no test or release step has to compare versions by hand.

### Code layout

- **`holo-docker/src/managed.rs`** (new) owns the header. It has four parts:
  - `Header { template, version, service, sha256 }`, with `parse(first_line)` and `render(&self)`;
  - `fn managed(template, service) -> String`, the header plus the rendered body, used by `scaffold::create` and by updates;
  - `fn inspect(path) -> Result<Option<Managed>>`. It reads a `compose.yml` of at most 1 MiB, and returns its header and whether the body still matches the checksum;
  - `fn plan(managed) -> Action`, which is one of `Current`, `Update { from, to }`, `Edited { from, to }` or `Unknown(template)`.
- **`holo-docker/src/scaffold.rs`** calls `managed::managed` for `Source::Template`.
- **`holo-docker/src/lib.rs`** exposes one function, with a small public row type:

  ```rust
  pub fn update_templates(config: &Config, check: bool, force: bool) -> Result<Templates>
  pub struct Templates { pub rows: Vec<Vec<String>>, pub failed: bool }
  ```

  It walks `config.stacks()` in name order, then each stack's services in deploy order.
- **`holo-update/src/update.rs`** calls it after the plugins, adds its rows to the `--check` table, and folds `failed` into the exit code. `holo-update` gains a dependency on `holo-docker`. It is the only crate that drives an update, so the binary stays a thin dispatcher.
- **`holo-update/src/lib.rs`** gets `--force` on `UpdateArgs`. Its help says that it only concerns managed template files.

### What each service gets

| State of `compose.yml` | `holo update` | `--check` row |
| --- | --- | --- |
| No header | Nothing | None |
| Header, version equal or newer than this holo's | Nothing | `<stack>:<id>  <template> <version>  up to date` |
| Header, older version, body matches the checksum | Rewrite, `info` line, hint to run `holo docker up` | `… -> <new>` |
| Header, older version, body edited | Error for that service, unless `--force` | `… edited` |
| Header with a template this holo doesn't know | `warn`, nothing | `… unknown template` |
| Header that doesn't parse, or a read error | Error for that service | `… failed` |

- **Errors.** An error, or a refused edit, is logged as `error!("template of <stack>:<id>: …")`. holo moves on to the next service, and the command exits with 1 at the end, as a failed plugin does.
- **The refusal for an edit** says that the file was changed by hand. It says to move the changes to `<id>/compose.local.yml`, then run `holo update` again, or to run `holo update --force` to drop them.
- **Rewrites** go through `files::write_atomic`.
- **Missing stacks.** A registered stack whose directory is missing is skipped with a `warn`, as `holo stack ls` already reports it.
- **Disabled services** are updated too, so that enabling one later deploys the current template.
- **One file at a time.** holo re-reads and re-checks each file just before writing it. A file changed between the check and the write is the user's race to lose, as with any editor. The time between the two is a single read, with no network in between.

### Finishing with the new binary

`update::run` returns right after holo replaced itself:
1. holo logs `running the new holo to finish the update`.
2. It runs `install::Exe::path` with the same arguments (`std::env::args_os().skip(1)`), and with `HOLO_UPDATE_HANDOFF=1` in the environment.
3. It returns the child's exit code.

The new process finds holo current, then updates the plugins and the templates with its own code.

- **Guard.** When `HOLO_UPDATE_HANDOFF` is set and holo would replace itself again, it fails instead. The error says that the release's binary reports version `<x>`, older than its tag. Without the guard, a release whose binary reports an old version would loop.
- **`--check`** never installs, so it never hands off.
- **The variable** is not a `holo config` key. holo only reads it.

### Complexity and errors

`update_templates` is split into a loop over stacks, a loop over services, `inspect`, `plan`, and one function that acts on an `Action`, which keeps each below a complexity of 10. Errors name the stack, the service id and the file. File contents never appear in an error: a managed file may hold resolved values if the user put them there.

### Tests

**Unit tests in `managed.rs`:**
- the header round trip, and every malformed form;
- the checksum over the body only;
- each `Action`, including a newer version and an unknown template.

**Unit tests in `scaffold.rs`:** the pinned template hash and version, and that `create` writes a header that `inspect` accepts.

**End-to-end tests in `crates/holo/tests/update.rs`.** Each registers a stack with managed files, whose headers are written by the test with an older version:
- an update rewrites a file and logs the hint;
- `--check` lists each state and writes nothing;
- an edited file is refused with exit 1, and other services still update;
- `--force` rewrites an edited file;
- a file without a header is untouched;
- a self-update hands off: the archive's script records its arguments and `HOLO_UPDATE_HANDOFF`;
- the guard refuses a second self-update.

**In `crates/holo/tests/cli.rs`:** `holo docker new --template dockflare` writes the header line.

## Risks / Trade-offs

- **The user edits the managed file anyway** → `holo update` refuses with a clear way out, and `--force` exists. The header comment and the README say where changes go.
- **The hand-off runs a binary that was just downloaded** → it is the same binary that holo just installed and that the user runs next anyway. The checksum check came first.
- **A template change that needs a migration**, such as a renamed service → a new version can't migrate data. The README asks template changes to stay compatible, and to explain a needed manual step in the release notes.

## Migration Plan

The only managed template doesn't exist on a real host yet: the test host will be set up from `v0.1.0`. A service created earlier with `--template` has no header, and the README explains how to adopt it:
1. Move its changes to `compose.local.yml`.
2. Move the service directory out of the stack, because `holo docker new` refuses an existing name.
3. Run `holo docker new --template` again with the same group and name.
4. Move `compose.local.yml` back into the new directory, and delete the old one.

The service's data lives in `data_dir` under its name, so it is untouched.
