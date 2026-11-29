# Design

## Context

See proposal.md for the motivation.

- **Releases.** They come from `.github/workflows/release.yml`. `mise run dist` builds two assets:
  - `holo-x86_64-unknown-linux-musl.tar.gz`, which holds `holo`, `LICENSE-APACHE` and `LICENSE-MIT` at its top level;
  - `SHA256SUMS`, written by `sha256sum` in the `<hex>  <name>` format.
- **Private repositories.** `l3uddz/holo` is private for now, so a token is needed until it is public. Plugin repositories can be private too.
- **Config.** `holo-config` owns `config.toml` and `env.toml`. `Config::variable` returns a stored variable, or a non-empty environment variable of the same name, which overrides it. `Config::exports` passes every stored variable on to `docker compose` and to plugins.
- **Plugins.** `crates/holo/src/plugin.rs` runs `holo-<name>` from `PATH`, and checks the name with `is_valid_name`.
- **Builds.** The binary must build on the `rust-version` in `Cargo.toml` (1.98, raised in this change so the code can use let-chains), pass `cargo deny`, and use no `unsafe`. `mise run test` runs `cargo test`, so the end-to-end tests run a debug build.
- **Review.** Sol reviewed the first plan. It found three problems:
  - the split between `[plugins]` in `config.toml` and binaries next to holo could disagree after a failed write;
  - an unregistered file next to holo could shadow a plugin on `PATH`;
  - the test API override could send the token to any origin.

  The maintainer chose a managed plugins directory and a debug-only override. This design follows those choices.

## Goals / Non-Goals

**Goals:**
- One command brings holo and every managed plugin to its latest release, with a checksum check and no partial binary at any time.
- Every interrupted or failed step leaves a state that holo either ignores or reports with a way out.
- holo's own requests never send the token anywhere but `https://api.github.com`, and a release binary can't be pointed elsewhere.
- Every network test runs against a local server, with no network.

**Non-Goals:**
- Templates (#20), other targets, signatures, rollback, version pinning.
- A lock against concurrent updates. Each write is an atomic rename, and two updates at the same time install the same latest release.

## Decisions

### Crate layout

A new crate, `crates/holo-update`, owns both commands and everything they share. `holo-config` doesn't change.

- **`github.rs`**: the API origin, the token, the redirect loop, `latest(repo) -> Release` and `download(asset) -> Vec<u8>`.
- **`release.rs`**: has three parts:
  - `Version` and the tag rule;
  - choosing the archive and `SHA256SUMS` from a release, and the checksum check;
  - taking `<binary>` out of the archive.
- **`install.rs`**: writes a file atomically, and syncs its directory.
- **`plugins.rs`**: has four parts:
  - the plugins directory;
  - `is_plugin_name`, moved from `crates/holo/src/plugin.rs` so both crates use one rule;
  - the repository rule;
  - reading `release.toml` into `Installed { repo, version }`, or `Broken`, and `path(name)`, which gives the binary of a managed plugin.
- **`update.rs`**: `holo update` and `--check`.
- **`plugin_cli.rs`**: `holo plugin add`, `ls` and `rm`.
- **`lib.rs`**: the clap types `UpdateArgs` and `PluginArgs`, with `run_update` and `run_plugin`.

The binary passes holo's own version (`CARGO_PKG_VERSION`) and its built-in command names. It takes the names from `Cli::command()` after `build()`, so clap's generated `help` is included. The external-subcommand variant in `main.rs` is renamed from `Plugin` to `External`, so it doesn't clash with the new `Plugin` command.

### The plugins directory

The directory is `$XDG_DATA_HOME/holo/plugins`, or `$HOME/.local/share/holo/plugins` when `XDG_DATA_HOME` is unset or empty. When neither is set, there are no managed plugins:
- plugin lookup uses `PATH`;
- `holo update` updates holo only;
- `holo plugin` fails with an error that says to set `XDG_DATA_HOME` or `HOME`.

Each plugin is a directory:

```text
plugins/
  backup/
    holo-backup      # mode 0755
    release.toml     # repo = "example/holo-backup"
                     # version = "1.2.0"
```

The binary and its record sit in one directory, and one rename creates or removes that directory. Every state that a crash can leave is one of these:

| State | Seen as | Way out |
| --- | --- | --- |
| `.<name>.add-*` or `.<name>.rm-*` directory | Ignored, because the name starts with `.` | None needed |
| `<name>/` with a valid `release.toml` and an executable `holo-<name>` | Installed | — |
| `<name>/` with a newer binary and the old `release.toml` (an update stopped between its two renames) | Installed at the old version | The next `holo update` installs the same release again |
| Anything else in `<name>/` | Broken | `holo plugin rm <name>` |

A repository rule, as in the first plan, applies to `repo`. It has two parts split by `/`, each made of ASCII letters, digits, `-`, `_` and `.`, and neither `.` nor `..`. `version` must parse as a bare `MAJOR.MINOR.PATCH`.

- **`add`:**
  1. Checks the name and the repository.
  2. Fails when `plugins/<name>` exists.
  3. Fetches, downloads and checks the release, all in memory.
  4. Creates a staging directory with `tempfile::Builder::new().prefix(".<name>.add-").tempdir_in(plugins)`.
  5. Writes both files into it, syncs them, and renames the directory to `<name>`. `rename` fails when `<name>` appeared since step 2 and isn't empty, so a race can't overwrite another install.

  Any failure drops the staging directory, which deletes it.
- **`update`** of a plugin writes the new binary through `install::replace` and then `release.toml` the same way.
- **`rm`:**
  1. Renames `<name>` to a fresh `.<name>.rm-<random>`, so the plugin disappears at once.
  2. Deletes that directory with `remove_dir_all`.
- **`ls`** reads each entry that doesn't start with `.`. It prints `name  repo  version`, or `name  broken`, aligned, on stdout.

### Plugin lookup

`crates/holo/src/plugin.rs` asks `holo_update::plugin_path(name)` first:
- **Installed:** holo runs that binary.
- **Broken:** holo fails with the hint to run `holo plugin rm <name>` and add it again. It doesn't fall back to `PATH`, which could run a different program with the same name.
- **Absent:** holo runs `holo-<name>` from `PATH`, as today.

Only binaries that holo installed take priority over `PATH`, so no other file can shadow a plugin. The help text and the unknown-command error say this.

### HTTPS client

- **Library.** `ureq` 3 with `default-features = false` and the feature `rustls-no-provider`, so neither `webpki-roots` nor ureq's default provider is pulled in.
- **TLS setup.** A direct `rustls` dependency, in the version ureq uses, with the `ring` feature. holo builds the `ring` `CryptoProvider` and passes it to ureq's TLS config explicitly, so no code path looks for a process-wide default.
- **Root certificates.** They come from `rustls_native_certs::load_native_certs()` and go in as `RootCerts::Specific`.
  - On Unix this reads the certificate files that `openssl-probe` finds, which works in a static musl binary. `SSL_CERT_FILE` and `SSL_CERT_DIR` override it.
  - When no certificate loads, holo fails with an error that says to install `ca-certificates`, or to set `SSL_CERT_FILE`.
- **Licences.** `deny.toml` adds ISC, for `ring`, and BSD-3-Clause, for `subtle`, which rustls requires. The maintainer approved both. Task 2.1 checks that `webpki-roots` isn't in the tree.
- **Proxies.** ureq reads `HTTPS_PROXY` and similar variables. holo keeps that for hosts behind a proxy, and the tests remove those variables.
- **Limits.**
  - A connect timeout of 30 seconds, and 5 minutes for each request.
  - Release JSON up to 1 MiB, `SHA256SUMS` up to 64 KiB, the archive up to 100 MiB.
  - The inflated archive stream is read through `Read::take(256 MiB)`, and the binary may be up to 128 MiB.
- **Logging.** ureq logs through the `log` crate. holo's `tracing-subscriber` has no `log` bridge (the `tracing-log` feature is off), so these lines go nowhere. A test pins this: a failed download after a redirect to a URL with a secret query must not show the query on stderr at `-vv`.

### Requests

Every request sends `User-Agent: holo/<version>` and `X-GitHub-Api-Version`. The version is the newest one that GitHub lists as supported when this is implemented. Sol saw `2026-03-10`, and task 3.1 checks it against both endpoints.

- **Metadata.** `GET <api>/repos/<owner>/<repo>/releases/latest` with `Accept: application/vnd.github+json`. GitHub returns the release marked latest, which is never a draft or a pre-release. holo reads `tag_name` and, for each asset, `name` and `url`. holo reads the JSON with `serde_json::Value`, so no derive dependency is needed.
- **Asset.** `GET <asset url>` with `Accept: application/octet-stream`. GitHub answers with the body (200) or with a redirect (302). That URL works for private repositories, unlike `browser_download_url`.

### Redirects and the token

ureq is set to `max_redirects(0)` and `max_redirects_will_error(false)`, so a 3xx comes back as a response. One function, `github::get`, follows redirects itself, at most five. ureq's own redirect rules can't enforce an origin: its `SameHost` mode ignores the port.

Each hop:
1. resolves `Location` against the current URL;
2. requires `https://`, or, in a debug build only, `http://` on `127.0.0.1` or `localhost`, so the tests' asset server on another port works;
3. for metadata, requires the API origin. GitHub uses redirects within the API origin for renamed repositories;
4. sends `Authorization: Bearer <token>` only when the URL's scheme, host and port equal the API origin.

**The token.**
- It is a `Token` newtype whose `Debug` prints `Token(***)`, and which has no `Display`. Only `github::get` reads its value, to build the header.
- Errors name the repository, the asset name and the HTTP status. They never name a URL or a header, because download URLs carry signed query strings.
- Lookup order:
  1. `GITHUB_TOKEN`, then `GH_TOKEN`, from holo's environment, when non-empty;
  2. `GITHUB_TOKEN` from `holo env`.

  The README recommends passing a fine-grained, read-only token for each run, such as `GITHUB_TOKEN="$(gh auth token)" holo update`. A token stored with `holo env`, or exported for the whole shell, also reaches `docker compose` and plugins, as every such variable does. The maintainer accepted that.

**HTTP errors.**
- **Rate limit.** A 403 or 429 with `x-ratelimit-remaining: 0` or a `retry-after` header is a rate limit. It ends the whole command, because further requests would fail too. The error gives the time from `x-ratelimit-reset`, or the seconds from `retry-after`. Without a token, it suggests one.
- **Not found or not allowed.** Another 401, 403 or 404 names the status and the repository. Without a token, it says that no release was found, or the repository is private, so set `GITHUB_TOKEN`. With a token, it says that no release was found, or the token is expired or can't read the repository.

### The test API address

`github::api_origin()` returns `https://api.github.com`. It reads `HOLO_GITHUB_API` only under `#[cfg(debug_assertions)]`, and then accepts only `http://127.0.0.1:<port>` or `http://localhost:<port>`. A release build has no code that reads the variable, so nobody who can set it can redirect the token or serve a binary. The live check confirms this with the release binary.

### Releases and versions

- **Tags.** A tag is `v` and three decimal numbers, `MAJOR.MINOR.PATCH`. `release.toml` and holo's own version hold the bare form.
- **What each command does with the latest tag:**

  | Latest tag compared with installed | `update` | `--check` | `plugin add` |
  | --- | --- | --- | --- |
  | Newer | Installs, `info` line | `-> <latest>` | — |
  | Equal or older | `info`: up to date | `up to date` | — |
  | Invalid | `warn`: skips, exit 0 | `invalid tag <tag>` | Error |

  `plugin add` installs whatever valid version is latest.
- **Asset names.** holo finds `<binary>-x86_64-unknown-linux-musl.tar.gz` and `SHA256SUMS` by name. A missing one is an error that names it.
- **The checksum.** holo finds the archive's line in `SHA256SUMS`, as `<hex>  <name>` or `<hex> *<name>`, and compares it with the SHA-256 of the archive.
- **The archive.** It is read entry by entry, through the size limit. holo takes the one regular file whose path is `<binary>` or `./<binary>`. A second matching entry, an empty file, or no match is an error. holo reads that entry into memory and writes no path from the archive, so `../x` and links can't write anywhere. It needs `tar` 0.4.46 or newer, which has the fix for PAX header parsing.
- **Target.** holo builds for x86_64 Linux only. On another target, `update` and `plugin add` fail with an error that names the supported target.

### Install

`install::replace(path, bytes)`:
1. Creates a `tempfile::NamedTempFile` in the parent directory, so the rename stays on one filesystem.
2. Writes the bytes, sets mode 0755, and calls `sync_all`.
3. Calls `persist` over `path`, then syncs the directory, by opening it and calling `File::sync_all`.

A failure drops the temporary file, which deletes it. When the directory isn't writable, the error names it and says to run holo as a user who can write to it.

holo's own target is `std::env::current_exe()`. On Linux that reads `/proc/self/exe`, which is the real file after links. If another process replaced the file while holo ran, the path ends in ` (deleted)` or no longer exists. holo checks both, and then fails with "holo was replaced while this command ran; run `holo update` again". Renaming over a running binary is safe on Linux, because the running process keeps the old file.

### `holo update`

- **Order.** holo first. An error for holo, or a rate limit, returns it, and the binary exits with 1. Each plugin then runs in name order, in its own step. An error is logged with `error!("plugin `<name>`: {err:#}")`, and holo moves on to the next plugin.
- **Exit code.** `run_update` returns the exit code: 1 when any plugin failed, otherwise 0.
- **`--check`.** It runs the metadata step only. A broken plugin prints `<name>  broken`.

### Complexity and errors

The release flow is split into one function per step: metadata, version decision, asset choice, download, checksum, extraction, install. That keeps every function below a cognitive complexity of 10. Every function returns `anyhow::Result` with context that names the repository, asset, plugin or directory. Nothing calls `unwrap`, `expect` or `panic` outside tests.

### Musl build check

`ring` compiles C and assembly, and `mise run ci` builds only for the host. A new task, `mise run build-musl`, runs `cargo build --locked --target x86_64-unknown-linux-musl -p holo` in the debug profile. `ci` depends on it, and CI runs it as a job.

A spike confirmed the stack before this was applied:
- **It works.** With an explicit `ring` provider and `RootCerts::Specific`, ureq 3.5.2 loaded 120 system certificates, reached `api.github.com`, and returned a 302 as a response. That held on Rust 1.85, the minimum at the time, and in the static musl build.
- **No `webpki-roots`** is in the tree.
- **musl needs a C compiler.** `ring`'s build looks for `x86_64-linux-musl-gcc`, which Debian's `musl-tools` provides. The maintainer chose that package over pointing the build at the host `gcc`. So:
  - the CI job and the release workflow install `musl-tools`;
  - the README's developer section lists it.

### Tests

**Unit tests in `holo-update`:**
- versions and tags;
- `SHA256SUMS`;
- choosing assets;
- archive extraction, from archives built in the test;
- the redirect rules;
- `release.toml` and the four directory states;
- `add` and `rm` staging, in a temporary directory;
- the atomic install;
- `Token`'s `Debug`.

**End-to-end tests** in `crates/holo/tests/cli.rs` for plugin lookup, and in a separate file, `crates/holo/tests/update.rs`, for `holo update` and `holo plugin`. That file has its own fake programs and its own `OnceLock`, and it is compiled only in debug builds:
- **Servers.** A small HTTP/1.1 server runs on `std::net::TcpListener` in a thread. It reads at most 16 KiB of request head, with a read timeout, answers with `Connection: close`, and records each request's path and headers. Two of them run on different ports, the API and the asset storage, and stop when the test drops them.
- **Environment.** Every command gets a temporary `XDG_DATA_HOME`. The proxy variables, `GITHUB_TOKEN` and `GH_TOKEN` are removed, so an ambient token can't change a test.
- **Release profile.** The update and plugin tests are compiled only under `#[cfg(debug_assertions)]`. A release build ignores `HOLO_GITHUB_API`, so those tests could otherwise reach the real GitHub.
- **Self-update.** Tests that replace holo run a copy of the built `holo`. These copies are made once, in the same `OnceLock` that writes the fake programs, before any test spawns a process. That avoids the `ETXTBSY` race that the suite already documents.
- **Archives.** A test archive holds a shell script as the binary, so a test can check that the new file is in place and runs.
- **Read-only directory.** This test is skipped when a probe file can be written despite mode 0555, as when it runs as root.

### Live check

A 404 from `l3uddz/holo` proves TLS and certificate loading. A bogus token's 401 proves that the header reaches GitHub. A real private download and replacement can't be checked before the first release. #13 records that check on the test server, after `v0.1.0` and a later release exist, as the maintainer chose.

**Results, 2026-11-29, on the development host.** The binary was the static-pie `holo` from `mise run dist`, run from a scratch directory with `env -i`, a temporary `HOLO_CONFIG` and `XDG_DATA_HOME`, and `holo update --check`:

| Run | Result |
| --- | --- |
| No token | `GitHub answered 404 for l3uddz/holo … set GITHUB_TOKEN`, exit 1. TLS worked, and the system certificates loaded. |
| `HOLO_GITHUB_API=http://127.0.0.1:9` | The same 404 from GitHub, not a refused connection, so the release binary ignores the variable. |
| `GITHUB_TOKEN=bogus` | `GitHub answered 401 … the token is expired or cannot read the repository`, so the header reached the API. |
| `GITHUB_TOKEN` from `gh auth token`, `-vv` | 404 with the token hint, so GitHub accepted the token and API version `2026-03-10`. The token appeared in neither stderr nor stdout. |

This check first showed that a 401 and a 404 gave the same message, so errors now name the status. The scratch directory was deleted afterwards.

## Risks / Trade-offs

- **A token in `holo env` reaches stacks and plugins** → documented, as accepted. The README recommends a token for each run.
- **GitHub API rate limit**, 60 requests an hour per IP address without a token and 5,000 with one → one metadata request per repository per run, plus two downloads per update. A token stays recommended after the repositories are public.
- **No signature, only a checksum from the same release** → the checksum catches corruption, not a compromised repository. Signing stays a non-goal.
- **A binary on a read-only or root-owned path** can't update itself → the error names the directory. The README recommends installing holo in `~/.local/bin`.
- **A plugin's data directory follows XDG** → a backup of the holo config (#17) doesn't include plugin binaries. They can be installed again from their repositories.

## Migration Plan

None. Nothing existing changes on disk.
