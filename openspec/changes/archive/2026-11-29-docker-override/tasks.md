# Tasks

## 1. Shared safe file writes

- [x] 1.1 Move the directory-relative file mechanics from `managed.rs` into `files.rs`, parameterized by file name, with the commit contract that design.md describes:
  - open without following links, and record identity, bytes, owner, group, mode and ACL;
  - stage at `0600`, with the owner, group and ACL before the final mode;
  - replace with the full check and the exchange;
  - create with `RENAME_NOREPLACE`, and `linkat` where that is unsupported;
  - remove only a version holo wrote;
  - keep "not published" errors apart from errors after publication.

  `managed.rs` keeps the header logic and uses the shared functions. Its staged name becomes `.<file name>.holo-<pid>-<nanos>-<n>`.

  Unit tests in `files.rs`:
  - create refuses a file that appeared before publication, and leaves no staged file;
  - the `linkat` path does the same;
  - replace keeps mode `0600`, the group and the ACL;
  - replace refuses a file whose bytes or mode changed after it was read;
  - remove and a version check leave a file that changed;
  - a failure before publication leaves the target untouched.

  The existing `managed.rs` tests pass, apart from the staged name.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test update`. Commit: `refactor(docker): share safe file replacement with other files`

## 2. Line editor for labels and environment

- [x] 2.1 Add `crates/holo-docker/src/local_yaml.rs` with the skeleton for a service, and the pure edit function over the subset that design.md defines. The function returns the new text, "unchanged", or an error with a line number and a reason.

  Unit tests:
  - set on an empty text, on the skeleton, on a file without `services:`, without the service key, and without the map;
  - replacing a value in place, keeping its indentation and a trailing comment, for double-quoted, single-quoted and plain values;
  - appending after the last entry when comments follow it;
  - comments, other services and other keys kept byte for byte, including a block scalar in another key;
  - quoted and plain service keys and entry keys;
  - emitted keys and values double-quoted, with `001` as a key;
  - the two-space default, and the step the file already uses;
  - a removal that empties a map removes its key, and keeps comment lines;
  - a removal of a missing key is unchanged;
  - value escaping of `"`, `\`, a newline and `$`.

  Refusal tests, each with the bytes unchanged and an error without the line's text:
  - a list, a flow map and `!reset`;
  - `<<: *defaults`, an anchor on the service key, and an alias value;
  - a block scalar, a continuation line and an unterminated quote;
  - a repeated key, a tab and a document marker.

  Verify with `cargo test -p holo-docker local_yaml`. Commit: `feat(docker): edit the labels and environment of compose.local.yml`

## 3. The override command

- [x] 3.1 Add `crates/holo-docker/src/overrides.rs` and the `override` subcommand in `lib.rs`, as design.md describes:
  - plain-string flags, so clap never echoes a value;
  - `KEY=VALUE` splitting and key checks;
  - service lookup with `Stack::find`, and `--all` refused;
  - hints with the service id and the user's stack option;
  - the flag form, with its rollback;
  - the editor form, with `VISUAL`, `EDITOR` and `vi`, the skeleton, the recheck of the path after the editor, and the editor's exit code;
  - the disabled-service warning;
  - the log lines.

  End-to-end tests in `crates/holo/tests/cli.rs`, with the fake `docker` and a fake editor script.

  Flag form:
  - a first label creates the file, and `compose.auto.yml` includes it;
  - a second label keeps the first label and a comment;
  - `--env` and `--unset-label` work, and an unset of a key that only `compose.yml` sets changes nothing;
  - an unchanged value writes nothing and runs no `docker`;
  - an invalid key, a key given twice, and `--env example-value` write nothing. stderr holds no `example-value`.

  Refused files:
  - list-form `labels`, refused with the file unchanged;
  - a linked file and a linked service directory;
  - mode `0600`, kept.

  Validation failures:
  - with a new fake that fails chosen `config --quiet` runs: a created file is removed, an existing file is restored, and the generated files match the stack without the change;
  - with tunnel routes: `compose.auto.ingress.yml` holds the stack's routes again;
  - a fake whose `config --quiet` rewrites `compose.local.yml` before failing: the foreign file is kept, and the error names it;
  - the hint names `--stack <name>` and the service id.

  Logs and selection:
  - `-vv` stderr holds no value;
  - `--all` is refused;
  - an unknown service points to `holo docker ls`;
  - a disabled service warns.

  Editor form:
  - the editor that `EDITOR` names, with an option, edits the file, and validation runs;
  - `VISUAL` wins over `EDITOR`;
  - an editor that saves through a rename is validated;
  - an editor that deletes the file validates the stack without it;
  - an editor that saves nothing removes the skeleton and runs no `docker`;
  - an editor that exits 1 fails and runs no `docker`;
  - an invalid editor save keeps the file and fails with the hint.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): add holo docker override`

## 4. Documentation

- [x] 4.1 Document the command in `README.md` next to the local overrides:
  - the editor form and its fallback order. The variable is shell text, and a GUI editor needs its wait option, such as `code --wait`;
  - the flags, and the shapes they refuse;
  - the rollback, and running `holo docker config` first when an override is refused;
  - that unset removes only the entry in `compose.local.yml`;
  - that values are written as given, so a literal `$` needs `$$`;
  - that secrets belong in `holo env set` and `${NAME}`;
  - that flags write under the service of the directory's name, and refuse linked directories.

  Update the `crates/holo-docker` entry in `AGENTS.md` with `overrides.rs` and `local_yaml.rs`, and with `files.rs` now holding the safe replacement.

  Verify with `typos` and `openspec validate --all --strict`, and by reading the README section against the spec deltas. Commit: `docs(docker): document holo docker override`

## 5. Verification

- [x] 5.1 Check against a real Compose, in a throwaway stack under the scratchpad with a unique directory name and dummy values. Run no `up`. Record the results for the PR.
  - Run `holo docker override` and `holo docker config`.
  - Inspect `docker compose config --format json` of that fixture directly, never printing it in full: it must show that the override label wins over the base value and that the base's other labels stay.
  - A comment-only skeleton is valid.
  - A mismatched Compose service name fails, and the rollback leaves the files as they were.
- [x] 5.2 Run `mise run ci`, and fix what it reports. Verify that it exits with code 0.

## 6. Implementation review

- [x] 6.1 Fix the findings of Sol's implementation review:
  - the line editor places new lines after deeper lines, such as a block scalar line that looks like a comment;
  - it refuses `|+` and `>+` anywhere, reads every YAML escape, and treats tabs as blanks;
  - it uses the file's line end, steps over sequence items at their key's indentation, and rewrites plain and empty values;
  - `files.rs` keeps a save that comes in during the swap back, and refuses contents over the read limit;
  - the editor's skeleton is created and removed through `files.rs`;
  - a dangling link after the editor is an error;
  - the rollback checks the stack again instead of restoring a snapshot of the generated files;
  - arguments that may hold a value are never shown;
  - hints quote the stack option for the shell.

  Update the spec deltas, the design and the README to match.

  Verify with `mise run ci`. Commit: `fix(docker): close the gaps the implementation review of override found`

- [x] 6.2 Fix the findings of Sol's re-check of 6.1:
  - block scalar headers after a tag or an anchor count, and scalar bodies are not checked;
  - hex escapes need hex digits;
  - arguments that start with `-`, and repeated unsets, are refused without showing them, before holo selects the stack;
  - the editor form opens the service directory only to create a skeleton, and reads the path again after removing one;
  - hints join a value that starts with `-` with `=`.

  Verify with `mise run ci`. Commit: `fix(docker): close the gaps the re-check of override found`

## Workflow follow-up

- Ask Sol to review the implementation, and fix the findings.
- Sync the delta specs into `openspec/specs/`, archive the change in the same PR, and check `openspec validate --all --strict`. Commit: `docs(openspec): archive the docker-override change`
- Open the PR into `main` for issue #28, and leave the merge to the maintainer.
