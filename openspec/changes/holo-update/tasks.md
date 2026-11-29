# Tasks

## 1. Crate and release handling

- [x] 1.1 Add `crates/holo-update` with `release.rs` and `install.rs`, as design.md describes.
  - Add `flate2`, `tar` (0.4.46 or newer) and `sha2` to the workspace dependencies, with exact versions that build on the minimum Rust version.
  - Make `tempfile` a normal dependency of this crate.

  Unit tests:
  - tags: `v1.2.3` parses; `1.2.3`, `v1.2`, `v1.2.3-rc.1`, `release-7` and an empty string don't; `v0.10.0` is greater than `v0.9.9`; a bare `1.2.3` parses as an installed version;
  - `SHA256SUMS`: lines with two spaces and with `*`; a missing line; a mismatch; a file over 64 KiB;
  - the archive: a top-level `holo` and `./holo` are taken; none of these is: no `holo`, an empty `holo`, two `holo` entries, `../holo`, a link named `holo`, a truncated archive, and an archive whose inflated size passes the limit;
  - choosing assets: both present, and each one missing;
  - the install writes mode 0755, replaces an existing file, and leaves no temporary file when the directory is read-only (skipped as root);
  - the check of holo's own path refuses a path that ends in ` (deleted)` and one that no longer exists.

  Verify with `cargo test -p holo-update`. Commit: `feat(update): add release checks and atomic install`

## 2. The GitHub client

- [ ] 2.1 Add `github.rs`, as design.md describes.
  - Add `ureq` (default features off, `rustls-no-provider`), `rustls` with `ring`, and `rustls-native-certs` to the workspace dependencies, with exact versions that build on the minimum Rust version.
  - Add ISC and BSD-3-Clause to `deny.toml`.
  - Check GitHub's list of supported API versions, and use the newest one.

  Check that:
  - `cargo tree -p holo-update` has no `webpki-roots`;
  - `cargo deny check` and `mise run msrv` pass.

  Unit tests:
  - the redirect rules: a same-origin hop keeps the token; another host, or the same host on another port, drops it; a metadata redirect to another origin is refused; `http://` to a non-loopback host is refused; the sixth redirect is an error;
  - the API origin: `HOLO_GITHUB_API` is accepted only as loopback `http://`, and refused as `http://192.0.2.1` or `https://example.com`;
  - status mapping: a primary rate limit, a `retry-after` limit, and 401, 403 and 404, with and without a token;
  - `Token`'s `Debug` output doesn't contain the value.

  Verify with `cargo test -p holo-update`. Commit: `feat(update): add the GitHub release client`

- [ ] 2.2 Add `mise run build-musl`, make `ci` depend on it, and add it as a job to `.github/workflows/ci.yml`.
  - Install `musl-tools` with `apt-get` in that job and in `release.yml`.
  - List it in the README's developer section.
  - Run `mise run dist` once to confirm that the release archive still builds.

  Commit: `ci(build): check the static musl build`

## 3. Plugins directory and lookup

- [ ] 3.1 Add `plugins.rs`, as design.md describes, with `is_plugin_name` moved from `crates/holo/src/plugin.rs`. In `crates/holo/src/plugin.rs`, run a managed plugin first, fail for a broken one, and else use `PATH`. Update the unknown-command error and the help text in `main.rs`.

  Unit tests:
  - the directory: `XDG_DATA_HOME` set, empty, and unset, and neither it nor `HOME` set, which gives no plugins directory;
  - the repository rule: `example/holo-backup` is accepted; `example`, `a/b/c`, `../x`, `./x`, `a b/c` and an empty part are refused;
  - reading the states: installed, broken without `release.toml`, broken with an invalid one, broken without the binary, and dot entries ignored.

  End-to-end tests. The test helper sets a temporary `XDG_DATA_HOME` for every command, and removes `GITHUB_TOKEN`, `GH_TOKEN` and the proxy variables.
  - A managed plugin runs, and wins over one on `PATH`.
  - A broken one fails with the `holo plugin rm` hint.
  - The existing plugin tests still pass, with the new error text.

  Verify with `cargo test -p holo-update` and `cargo test -p holo --test cli`. Commit: `feat(cli): run managed plugins before PATH`

## 4. `holo update`

- [ ] 4.1 Add `update.rs` and `UpdateArgs` with `--check`, and wire `Command::Update` into `crates/holo/src/main.rs`, passing holo's version. Rename the external-subcommand variant to `External`.

  In `crates/holo/tests/cli.rs`, add:
  - the local API and asset servers;
  - a helper that builds a release archive and its `SHA256SUMS`;
  - the holo copies, made before any test spawns a process.

  End-to-end tests:
  - Releases and versions:
    - a newer release replaces the copied holo with the archive's script, and logs both versions;
    - an equal release changes nothing and logs that holo is up to date;
    - `--check` prints the aligned line and requests no asset;
    - a full release tagged `release-7` is skipped with a warning, and exits with 0;
  - Bad releases: a wrong checksum, a missing `SHA256SUMS`, and an archive without `holo` each fail and leave the binary unchanged.
  - Downloads: both a direct 200 and a 302 from the asset URL install.
  - The token:
    - the API requests carry `Authorization: Bearer <token>`, and the request to the asset server carries none;
    - with `-vv`, a failed download after a redirect to `?sig=secret456` leaves neither the token nor `secret456` on stderr;
    - without a token, a 404 fails with the `GITHUB_TOKEN` hint; with a token, a 401 fails with the expired-token hint;
    - `GH_TOKEN` is used when `GITHUB_TOKEN` is unset, and a token stored with `holo env set GITHUB_TOKEN` is used when both are unset.
  - Rate limits: a 403 with `x-ratelimit-remaining: 0` fails with the reset time and checks no plugin, and a 429 with `retry-after: 30` fails with that wait.
  - Install problems: a read-only directory fails with an error that names it (skipped as root), and `HOLO_GITHUB_API=http://192.0.2.1` fails before any request.
  - Plugins: with two managed plugins, where the first one's repository answers 404, holo logs an error for it, updates the second's binary and `release.toml`, and exits with 1.
  - A broken plugin fails in `update` with the `holo plugin rm` hint, and `--check` prints it as `broken`.
  - Compile these tests only under `#[cfg(debug_assertions)]`.
  - A `holo-update` on `PATH` doesn't run.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(update): add holo update for holo and its plugins`

## 5. `holo plugin`

- [ ] 5.1 Add `plugin_cli.rs` and `PluginArgs` with `add`, `ls` and `rm`, and wire `Command::Plugin` into `main.rs`. Pass the built-in command names from `Cli::command()` after `build()`, so they include `help`.

  End-to-end tests:
  - `add` installs `backup` under `XDG_DATA_HOME`, and `holo backup` then runs it;
  - `add` fails, and leaves no directory, for each of:
    - an installed name;
    - `docker` and `help`;
    - an invalid name or repository;
    - an invalid tag;
    - a failed download;
  - `ls` prints aligned lines in name order, lists a broken plugin as `broken`, and with no plugin prints nothing;
  - `rm` removes an installed plugin and a broken one, after which `holo backup` is an unknown command;
  - `rm` of an unknown name points to `holo plugin ls`.

  Verify with `cargo test -p holo --test cli`. Commit: `feat(update): add holo plugin add, ls and rm`

## 6. Docs

- [ ] 6.1 README:
  - **Updating:**
    - `holo update` and `--check`;
    - the token order;
    - a fine-grained, read-only token passed for each run, as in `GITHUB_TOKEN="$(gh auth token)" holo update`;
    - a token is recommended for public repositories too, because of the higher rate limit;
    - a token stored with `holo env`, or exported for the whole shell, also reaches stacks and plugins.
  - **Installing:** install holo in `~/.local/bin`, so it can update itself.
  - **Plugins:**
    - `holo plugin add`, `ls` and `rm`;
    - the plugins directory;
    - that managed plugins run before `PATH`;
    - what to do about a broken plugin;
    - the release format a plugin repository must publish.
  - **Roadmap:** move `holo update` from the roadmap to the features, and leave template updates (#20) on it.

  Verify by reading the README against the delta specs. Commit: `docs(readme): describe holo update and plugins`

- [ ] 6.2 AGENTS.md:
  - add `crates/holo-update` and its modules to the layout;
  - add the `build-musl` task to the list of checks;
  - add the rules that the token goes only to `https://api.github.com`, that `HOLO_GITHUB_API` exists only in debug builds, and that download URLs are never logged.

  Commit: `docs(agents): describe the holo-update crate`

## 7. Live check

- [ ] 7.1 On this development host, read-only, check the release binary against the real GitHub API. `l3uddz/holo` has no release yet, so `releases/latest` answers 404 to a valid token.
  - Run `mise run dist`, and copy `dist/`'s `holo` into a scratch directory, so no installed binary can change. Run every command with a temporary `HOLO_CONFIG` and `XDG_DATA_HOME`, and, unless a step sets one, with `GITHUB_TOKEN` and `GH_TOKEN` removed.
  - Run `holo update --check` there without a token. Expect a 404 with the `GITHUB_TOKEN` hint. That shows that TLS works and the system certificates load in the static binary.
  - Run it with `HOLO_GITHUB_API=http://127.0.0.1:9` as well. Expect the same 404 from GitHub, not a refused connection. That shows that the release binary ignores the variable.
  - Run it with `GITHUB_TOKEN=bogus`. Expect a 401 with the expired-token hint. That shows that the header reaches the API.
  - Run it with `GITHUB_TOKEN="$(gh auth token)"`. Expect a 404 with the expired-token hint, which shows that GitHub accepted the token. Never echo the token, and check that stderr doesn't contain it.

  Delete the scratch directory afterwards. Verify by recording the results in design.md. Commit: `docs(openspec): record the live check of holo update`

## 8. Integration

- [ ] 8.1 Sync the delta specs into `openspec/specs/updates` and `plugin-registry` (new) and `cli`, add both new capabilities to the list in AGENTS.md, and run `openspec validate --all --strict`. Commit: `docs(openspec): sync the holo update specs`
- [ ] 8.2 Archive the change with `openspec archive holo-update --skip-specs --yes`, and validate again. Commit: `docs(openspec): archive the holo update change`
- [ ] 8.3 Run `mise run ci` on the final tree.

## Workflow follow-up

- Open the PR from `feat/19-holo-update` into `main` with `Closes #19`.
- Plan #20, versioned templates, as its own change. Tag `v0.1.0` only after both are merged, and only with the maintainer's go-ahead.
- On #13, record a real `holo update` on the test server once `v0.1.0` and a later release exist. It must cover a private metadata request, both asset downloads, and the replacement of the binary.
