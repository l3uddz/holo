# Design

## Context

See proposal.md for the motivation.

- Releases come from `.github/workflows/release.yml`. `mise run dist` builds `holo-x86_64-unknown-linux-musl.tar.gz`, which holds `holo`, `LICENSE-APACHE` and `LICENSE-MIT` at its top level, and `SHA256SUMS`, written by `sha256sum` in the `<hex>  <name>` format.
- `l3uddz/holo` is private for now, so a token is needed until it is public. Plugin repositories can be private too.
- `holo-config` owns the config file. It already stores `[stacks]` next to the preferences, and `holo env` variables in `env.toml`. `Config::variable` returns a stored variable, or a non-empty environment variable of the same name, which overrides it.
- `crates/holo/src/plugin.rs` runs `holo-<name>` from `PATH` and checks the name with `is_valid_name`.
- The binary must build on Rust 1.85, pass `cargo deny`, and use no `unsafe`.

## Goals / Non-Goals

**Goals:**
- One command brings holo and every registered plugin to its latest release, with a checksum check and no partial binary at any time.
- The same command works for public and private repositories, and the token never leaves the GitHub API host.
- Every network test runs against a local server, with no network.

**Non-Goals:**
- Templates (#20), other targets, signatures, rollback, version pinning.

## Decisions

### Crate layout

A new crate, `crates/holo-update`, owns both commands. They share the GitHub client, the archive handling and the install step.

- **`github.rs`**: the API address, the token, `latest(repo) -> Release` and `download(asset) -> Vec<u8>`.
- **`release.rs`**: picks the archive and `SHA256SUMS` from a release, checks the checksum, and takes `<binary>` out of the archive.
- **`install.rs`**: writes a binary atomically into a directory.
- **`update.rs`**: `holo update` and `--check`.
- **`plugin.rs`**: `holo plugin add`, `ls` and `rm`.
- **`lib.rs`**: the clap types `UpdateArgs` and `PluginArgs`, with `run_update` and `run_plugin`.

`holo-config` owns the registry and its rules, because it reads and writes the file:
- **`src/plugins.rs`** (new) has:
  - `Plugin { repo, version }`;
  - `Version`, parsed from `MAJOR.MINOR.PATCH` with an optional leading `v`, ordered by number;
  - `is_plugin_name`, moved from `crates/holo/src/plugin.rs` so both crates use one rule;
  - the repository rule: two parts split by `/`, each made of ASCII letters, digits, `-`, `_` and `.`, and neither `.` nor `..`.
- `file.rs` reads and writes `[plugins.<name>]` tables, as it does `[stacks]`.
- `Config` gains `plugins()`, `add_plugin`, `set_plugin_version` and `remove_plugin`. `save()` writes the plugins with everything else, so `holo config set` and `holo stack add` keep them.

The binary passes holo's own version (`CARGO_PKG_VERSION`) and its list of built-in command names, taken from clap's `Cli::command()`, so `holo-update` hard-codes neither. The external-subcommand variant in `main.rs` is renamed from `Plugin` to `External`, so it doesn't clash with the new `Plugin` command.

### HTTPS client

- **Library.** `ureq` 3 with default features off, its `rustls` support with the `ring` provider, and root certificates loaded through `rustls-native-certs`. The exact feature set is settled at implementation; the constraint is that `cargo deny check` passes and `webpki-roots`, whose CDLA licence isn't allowed, isn't in the tree. `deny.toml` adds ISC for `ring`.
- **Why native certificates.** The release binary is static musl, so there is no system TLS library to call, but Debian hosts have `/etc/ssl/certs`. `rustls-native-certs` reads it, and also honours `SSL_CERT_FILE`.
- **Limits.** A connect timeout of 30 seconds, a global timeout of 5 minutes, and a body limit of 100 MiB for an archive.
- **Headers.** Every API request sends:
  - `User-Agent: holo/<version>`, which GitHub requires;
  - `Accept: application/vnd.github+json`;
  - `X-GitHub-Api-Version: 2022-11-28`.

The JSON is read with `serde_json::Value`, so no derive dependency is added.

### The release flow

1. `GET <api>/repos/<owner>/<repo>/releases/latest`. GitHub returns the newest release that is neither a draft nor a pre-release. holo reads `tag_name` and, for each asset, `name` and `url`.
2. Parse the tag with `Version`. A tag that doesn't parse, or has a pre-release part, is skipped with an `info` line. Compare it with the installed version, and stop when it isn't newer.
3. Find `<binary>-x86_64-unknown-linux-musl.tar.gz` and `SHA256SUMS`. A missing one is an error that names it.
4. Download each asset from its API `url` with `Accept: application/octet-stream`. That URL works for private repositories, unlike `browser_download_url`.
5. Find the archive's line in `SHA256SUMS`, accepting `<hex>  <name>` and `<hex> *<name>`, and compare it with the SHA-256 of the archive. A mismatch, or no line, is an error.
6. Read the gzip tar archive entry by entry, and take the regular file whose path is `<binary>` or `./<binary>`. holo reads that one entry into memory and never unpacks paths to disk, so an entry such as `../x` or a link can't write anywhere.
7. Install it, as the next section describes.

holo runs on x86_64 Linux only. A build for another target fails `update` and `plugin add` with an error that names the supported target, instead of installing a binary that can't run.

### Redirects and the token

The token is a `Token` newtype whose `Debug` prints `Token(***)` and which has no `Display`. Only `github.rs` reads its value, to build one `Authorization: Bearer` header.

The client follows no redirect by itself, because `max_redirects` is 0 and a redirect is returned, not raised as an error. `download` handles a 3xx itself:
- It reads `Location` and resolves it against the request URL.
- It follows at most five redirects.
- It sends the `Authorization` header only when the URL has the same scheme, host and port as the API address. GitHub's asset storage is another host, so it never gets the token.
- It refuses `http://` for any host but `127.0.0.1` or `localhost`.

This keeps the rule in holo's code and under its tests, rather than relying on a default of the library.

No log line, error or stdout line includes a header. `ureq` errors name the URL and the status, never the headers, and URLs carry no token.

Token lookup, in order:
1. `GITHUB_TOKEN`, then `GH_TOKEN`, from holo's environment, when non-empty;
2. `GITHUB_TOKEN` from `holo env`.

Like every stored variable, a stored `GITHUB_TOKEN` is also passed to `docker compose` and to plugins. The README says so and recommends a fine-grained token that can only read the contents of the repositories holo installs from.

A 401, 403 or 404 from the API is an error that names the repository. Without a token, it says that no release was found, or the repository is private, so set `GITHUB_TOKEN`. With a token, it says that no release was found, or the token is expired or can't read the repository.

### API address

`HOLO_GITHUB_API` replaces `https://api.github.com`, so the end-to-end tests can point holo at a local server. It isn't a `holo config` key, because a user has no reason to change it. holo checks it like a redirect target: `https://`, or `http://` on `127.0.0.1` or `localhost` only.

### Install

`install::replace(dir, name, bytes)`:
1. Create a `tempfile::NamedTempFile` in `dir`, so the rename stays on one filesystem.
2. Write the bytes, set mode 0755, and `sync_all`.
3. `persist` it over `dir/name`.

A failure drops the temporary file, which deletes it. When `dir` isn't writable, the error names `dir` and says to run holo as a user who can write to it. On Linux, renaming over a running binary is safe: the running process keeps the old file.

- **holo's own target** is `std::env::current_exe()`. On Linux that is the real file after links, so a link in `PATH` keeps pointing at the new binary.
- **A plugin's target** is `holo-<name>` in the same directory.

### Plugin commands

- **`add`:**
  1. Checks the name with `is_plugin_name` and against the built-in names, then the repository rule.
  2. Fails when the name is registered, or when `holo-<name>` already exists in the directory.
  3. Installs the release, then calls `add_plugin` and `save`.
  4. If saving fails, deletes the binary it just installed, so no unregistered file blocks a retry.
- **`ls`** prints `name  repo  version` lines, aligned, on stdout.
- **`rm`** deletes the binary, accepting that it's already missing (with an `info` line), then unregisters and saves.

Only `add` and `update` write a plugin's binary, so holo never overwrites a file that it didn't install for a registered plugin.

### `holo update`

- **Order.** holo first. An error for holo returns it, and the binary exits with 1, as for any command. Each plugin, in name order, then runs in its own step. An error is logged with `error!("plugin `<name>`: {err:#}")`, and holo moves on to the next plugin.
- **Exit code.** `run_update` returns the exit code: 1 when any plugin failed, otherwise 0.
- **Plugin versions.** After a plugin installs, holo calls `set_plugin_version` and saves once per plugin, so a later failure keeps the earlier updates recorded.
- **`--check`.** It runs steps 1 and 2 only. It prints `<name>  <installed> -> <latest>`, or `<name>  <installed>  up to date`, in aligned columns.

### Plugin lookup in holo's directory

`crates/holo/src/plugin.rs` first checks whether `<dir of current_exe>/holo-<name>` exists, and runs that path. Otherwise it runs `holo-<name>` through `PATH` as today. A plugin installed by `holo plugin add` then runs even when holo's directory is not on `PATH`, and it wins over another copy on `PATH`.

### Complexity and errors

The release flow is split at the numbered steps above, one function each, so every function stays below a cognitive complexity of 10. Every function returns `anyhow::Result` with context that names the repository, asset or path. Nothing calls `unwrap`, `expect` or `panic` outside tests.

### Tests

**Unit tests in `holo-update`:**
- version parsing and order;
- `SHA256SUMS` parsing;
- choosing assets;
- taking the binary out of an archive built in the test, including `./holo`, a missing binary, and `../holo`, which must not be taken;
- the same-origin and `http://` rules for redirects;
- the atomic install into a temporary directory.

**End-to-end tests in `crates/holo/tests/cli.rs`.** A small HTTP/1.1 server, written in the test file on `std::net::TcpListener` in a thread, serves canned responses and records each request's path and headers. Two of them run on different ports: the API, and the asset storage that the API redirects downloads to.

Each test copies the built `holo` into a temporary directory and runs the copy, so self-updates and installed plugins land there, never in `target/`. A test archive holds a shell script as the binary, so the tests can check that the new file is in place and runs.

## Risks / Trade-offs

- **The token in `holo env` reaches stacks and plugins** → documented. Environment variables, and a fine-grained read-only token, avoid it. Once `l3uddz/holo` is public, holo itself needs no token.
- **GitHub API rate limit**, 60 requests an hour without a token → one request per repository per run, plus two downloads per update. That is well within the limit.
- **No signature, only a checksum from the same release** → the checksum catches corruption, not a compromised repository. Signing stays a non-goal for now.
- **A binary on a read-only or root-owned path** can't update itself → the error names the directory. The README recommends installing holo in `~/.local/bin`.

## Migration Plan

None. `[plugins]` is new, and an older holo would reject it as an unknown key. That matters only when downgrading, which is not supported.
