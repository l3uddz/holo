# Tasks

## 1. The registry

- [ ] 1.1 Add `crates/holo-config/src/plugins.rs` with `Plugin`, `Version`, `is_plugin_name` (moved from `crates/holo/src/plugin.rs`) and the repository rule, as design.md describes. In `file.rs`, read and write `[plugins.<name>]` tables. In `Config`, add `plugins()`, `add_plugin`, `set_plugin_version` and `remove_plugin`.

  Unit tests:
  - `Version` parses `1.2.3` and `v1.2.3`, rejects `1.2`, `1.2.3-rc.1`, `01.2.3x` and an empty string, and orders `0.10.0` above `0.9.9`;
  - the repository rule accepts `example/holo-backup` and rejects `example`, `a/b/c`, `../x`, `./x`, `a b/c` and an empty part;
  - the file round-trips `[stacks]`, the preferences and `[plugins]` together;
  - an invalid entry fails with an error that names the plugin;
  - `set` and `unset` keep the plugins.

  End-to-end test: `holo config set` on a file with `[plugins]` keeps the table.

  Verify with `cargo test -p holo-config` and `cargo test -p holo --test cli`. Commit: `feat(config): record installed plugins in the config file`

## 2. Plugin lookup

- [ ] 2.1 In `crates/holo/src/plugin.rs`, run `holo-<name>` from the directory of `current_exe()` when it exists there, else from `PATH`. Change the unknown-command error to "no `holo-<name>` next to holo or on PATH". Use `holo_config::is_plugin_name`.

  End-to-end tests, with the built `holo` copied into a temporary directory:
  - a plugin next to the copy runs although that directory isn't on `PATH`;
  - it wins over a plugin of the same name on `PATH`;
  - the existing plugin tests still pass, with the new error text.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(cli): run plugins from holo's own directory first`

## 3. The release client

- [ ] 3.1 Add `crates/holo-update` with `github.rs`, `release.rs` and `install.rs`, as design.md describes. Add `ureq`, `rustls-native-certs`, `flate2`, `tar` and `sha2` to the workspace dependencies, with exact versions that build on Rust 1.85. Make `tempfile` a normal dependency of this crate. Add ISC to `deny.toml`.

  Check that:
  - `cargo tree -p holo-update` has no `webpki-roots`;
  - `cargo deny check` and `mise run msrv` pass;
  - `mise run dist` still builds the static musl binary. `ring` compiles C and assembly, and `mise run ci` doesn't build for musl, so a failure would otherwise first show on the release tag. If the build needs a musl C compiler, such as `musl-gcc` from `musl-tools`, add it to `mise run dist` or as a step in `.github/workflows/release.yml`, and describe it in the README's release section.

  Unit tests:
  - `SHA256SUMS` lines with two spaces and with `*`; a missing line; a mismatch;
  - the archive: a top-level `holo`, `./holo`, no `holo`, and `../holo` or a link named `holo`, neither of which is taken;
  - choosing assets: both present, and each one missing;
  - redirects: the same origin keeps the token, another host or port drops it, `http://` to a non-loopback host is refused, and the sixth redirect is an error;
  - `HOLO_GITHUB_API` accepts `https://` and loopback `http://`, and refuses `http://192.0.2.1`;
  - `Token`'s `Debug` output doesn't contain the value;
  - the install writes mode 0755, replaces an existing file, and leaves no temporary file when the directory is read-only.

  Verify with `cargo test -p holo-update`. Commit: `feat(update): add the GitHub release client`

## 4. `holo update`

- [ ] 4.1 Add `update.rs` and `UpdateArgs` with `--check`, and wire `Command::Update` into `crates/holo/src/main.rs`, passing holo's version. Rename the external-subcommand variant to `External`.

  In `crates/holo/tests/cli.rs`, add the local API and asset servers, and a helper that builds a release archive and its `SHA256SUMS`.

  End-to-end tests:
  - a newer release replaces the copied holo with the archive's script, and logs both versions;
  - an equal release changes nothing and logs that holo is up to date;
  - `--check` prints the aligned line and downloads no asset;
  - a wrong checksum, a missing `SHA256SUMS`, and an archive without `holo` each fail and leave the binary unchanged;
  - a pre-release tag is skipped;
  - with a token, the API requests carry `Authorization: Bearer <token>`, and the request to the asset server carries none;
  - with `-vv`, stderr doesn't contain the token;
  - a 404 without a token fails with the `GITHUB_TOKEN` hint, and a 401 with a token fails with the hint about an expired token;
  - `GH_TOKEN` is used when `GITHUB_TOKEN` is unset, and a token stored with `holo env set GITHUB_TOKEN` is used when both are unset;
  - a read-only directory fails with an error that names it;
  - `HOLO_GITHUB_API=http://192.0.2.1` fails before any request;
  - with two registered plugins, where the first one's repository answers 404, holo logs an error for it, updates the second, records only the second's new version, and exits with 1;
  - a `holo-update` on `PATH` doesn't run.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(update): add holo update for holo and its plugins`

## 5. `holo plugin`

- [ ] 5.1 Add `plugin.rs` and `PluginArgs` with `add`, `ls` and `rm`, and wire `Command::Plugin` into `main.rs`, passing the built-in command names from `Cli::command()`.

  End-to-end tests:
  - `add` installs `holo-backup` next to the copied holo and records it, and `holo backup` then runs it;
  - `add` fails, changing nothing, for: a registered name; a built-in name such as `docker`; an invalid name or repository; an existing `holo-backup` file; and a failed download;
  - `ls` prints aligned lines in name order, and with no plugin prints nothing;
  - `rm` deletes the binary and the entry, and still unregisters when the binary is missing;
  - `rm` of an unknown name points to `holo plugin ls`.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(update): add holo plugin add, ls and rm`

## 6. Docs

- [ ] 6.1 README:
  - a section on updating: `holo update`, `--check`, the token order, a fine-grained read-only token, and that a stored `GITHUB_TOKEN` also reaches stacks and plugins;
  - installing in `~/.local/bin`, so holo can update itself;
  - a section on plugins: `holo plugin add`, `ls` and `rm`, where they are installed, and the release format a plugin repository must publish;
  - move `holo update` from the roadmap to the features, leaving template updates (#20) on it.

  Verify by reading the README against the delta specs. Commit: `docs(readme): describe holo update and plugins`

- [ ] 6.2 AGENTS.md: add `crates/holo-update` and its modules to the layout, `src/plugins.rs` to `holo-config`, and the rule that the token is sent only to the API origin. Commit: `docs(agents): describe the holo-update crate`

## 7. Live check

- [ ] 7.1 On this development host, read-only, check TLS, the certificates and the token against the real GitHub API, with the release binary. `l3uddz/holo` has no release yet, so `releases/latest` answers 404 with or without a valid token, and only a bad token tells the two apart.
  - Run `mise run dist`, and copy `dist/`'s `holo` into a scratch directory, so no installed binary can change.
  - Run `holo update --check` there without a token. Expect a 404 with the `GITHUB_TOKEN` hint. This shows that TLS works and the system certificates load in the static binary.
  - Run it with `GITHUB_TOKEN=bogus`. Expect a 401 with the expired-token hint. This shows that the header reaches the API.
  - Run it with `GITHUB_TOKEN="$(gh auth token)"`. Expect a 404 with the expired-token hint, which shows that GitHub accepted the token. Never echo the token, and check that stderr doesn't contain it.

  Delete the scratch directory afterwards. Verify by recording the results in design.md. Commit: `docs(openspec): record the live check of holo update`

## 8. Integration

- [ ] 8.1 Sync the delta specs into `openspec/specs/updates` and `plugin-registry` (new) and `cli`, add both new capabilities to the list in AGENTS.md, and run `openspec validate --all --strict`. Commit: `docs(openspec): sync the holo update specs`
- [ ] 8.2 Archive the change with `openspec archive holo-update --skip-specs --yes`, and validate again. Commit: `docs(openspec): archive the holo update change`
- [ ] 8.3 Run `mise run ci` on the final tree.

## Workflow follow-up

- Open the PR from `feat/19-holo-update` into `main` with `Closes #19`.
- Plan #20, versioned templates, as its own change. Tag `v0.1.0` only after both are merged, and only with the maintainer's go-ahead.
- The first real `holo update` runs on the test server after `v0.1.0` and a later release. Record it on #13.
