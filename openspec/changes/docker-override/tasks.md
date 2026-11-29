# Tasks

## 1. Shared safe file writes

- [ ] 1.1 Move the directory-relative file mechanics from `managed.rs` into `files.rs`, as design.md describes, and parameterize them by file name:
  - open without following links, and read a regular file with its identity and attributes;
  - replace, keeping the owner, group, mode and ACL, with the exchange;
  - create with `O_EXCL`;
  - remove a file only if it is still the one holo wrote.

  `managed.rs` keeps the header logic and uses the shared functions. Its staged name becomes `.<file name>.holo-<pid>-<nanos>-<n>`.

  Unit tests in `files.rs`:
  - create refuses an existing file;
  - remove leaves a file that changed;
  - replace keeps mode `0600` and the group.

  The existing `managed.rs` tests pass unchanged, apart from the staged name.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test update`. Commit: `refactor(docker): share safe file replacement with other files`

## 2. Line editor for labels and environment

- [ ] 2.1 Add `crates/holo-docker/src/local_yaml.rs`, as design.md describes. It provides:
  - the skeleton for a service;
  - a pure function that applies set and unset edits of labels and environment variables, and returns the new text, "unchanged", or an error with a line number and a reason.

  Unit tests:
  - set on an empty text, on the skeleton, on a file without `services:`, without the service key, and without the map;
  - replacing a value in place;
  - appending after the last entry;
  - comments and other keys kept byte for byte, including a block scalar in another key;
  - quoted and plain service keys and entry keys;
  - the two-space default, and the step the file already uses;
  - a removal that empties a map removes its key;
  - a removal of a missing key is unchanged;
  - value escaping of `"`, `\`, a newline and `$`;
  - every refusal in the spec: a list, a flow map, `!reset`, an anchor, a continuation line, a repeated key, a tab, a document marker. None of these errors holds the line's text.

  Verify with `cargo test -p holo-docker local_yaml`. Commit: `feat(docker): edit the labels and environment of compose.local.yml`

## 3. The override command

- [ ] 3.1 Add `crates/holo-docker/src/overrides.rs` and the `override` subcommand in `lib.rs`, as design.md describes:
  - service lookup with `Stack::find`;
  - `--all` refused with the other single-stack commands;
  - the key checks, and a key given twice;
  - the flag form with its rollback, through a new `Deployment::regenerate`;
  - the editor form with `VISUAL`, `EDITOR` and `vi`, the skeleton, its removal when unchanged, and the editor's exit code;
  - the disabled-service warning;
  - the log lines, which name keys and never values.

  End-to-end tests in `crates/holo/tests/cli.rs`, with the fake `docker` and a fake editor script on `PATH` or in `EDITOR`:
  - a first label creates the file, and `compose.auto.yml` includes it;
  - a second label keeps the first label and a comment;
  - `--env` and `--unset-label`, and an unset of a key that only `compose.yml` sets;
  - an unchanged value writes nothing and runs no `docker`;
  - an invalid key, and a key given twice, write nothing;
  - a list-form `labels` is refused, and the file is unchanged;
  - a link is refused for flags;
  - mode `0600` is kept;
  - a failing `docker compose config` (a new fake that fails `config --quiet`) removes the created file and regenerates `compose.auto.yml` without it, and an existing file is restored;
  - `-vv` stderr holds no value;
  - `--all` is refused;
  - an unknown service points to `holo docker ls`;
  - a disabled service warns;
  - the editor that `EDITOR` names, with an option, edits the file, and validation runs;
  - `VISUAL` wins over `EDITOR`;
  - an editor that saves nothing removes the skeleton and runs no `docker`;
  - an editor that exits 1 fails and runs no `docker`;
  - an invalid editor save keeps the file and fails with the hint.

  Verify with `cargo test -p holo-docker` and `cargo test -p holo --test cli`. Commit: `feat(docker): add holo docker override`

## 4. Documentation and specs

- [ ] 4.1 Document the command in `README.md` next to the local overrides:
  - the editor form and its fallback order, with `code --wait` as an example;
  - the flags, and the shapes the flags refuse;
  - the rollback;
  - that unset removes only the entry in `compose.local.yml`;
  - that a value is written as given, so a literal `$` needs `$$`;
  - that secrets belong in `holo env set` and `${NAME}`;
  - that flags reach only the service whose name the directory has.

  Update the `crates/holo-docker` entry in `AGENTS.md` with `overrides.rs` and `local_yaml.rs`, and with `files.rs` now holding the safe replacement.

  Check with `openspec validate --all --strict`, and read the README section against the spec deltas. Commit: `docs(docker): document holo docker override`

## 5. Checks

- [ ] 5.1 Check against a real Compose, in a throwaway stack under the scratchpad with a unique directory name, using only `holo docker override` and `holo docker config`:
  - an override label wins over the template's value;
  - a comment-only skeleton is valid;
  - a mismatched Compose service name fails and rolls back.

  Run no `up`. Record the results for the PR.
- [ ] 5.2 Run `mise run ci`, and fix what it reports.

## Workflow follow-up

- Ask for a code review of the branch (Sol), and fix the findings.
- Sync the delta specs into `openspec/specs/`, archive the change in the same PR, and check `openspec validate --all --strict`.
- Open the PR into `main` for issue #28, and leave the merge to the maintainer.
