//! End-to-end tests against local servers that stand in for the GitHub API
//! and its asset storage.
//!
//! Only debug builds read `HOLO_GITHUB_API`, so these tests would reach the
//! real GitHub in a release build and are compiled only in debug builds.
#![cfg(all(unix, debug_assertions))]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::Duration;

use assert_cmd::Command;
use common::Sandbox;
use predicates::prelude::*;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

/// The version of the holo under test.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A newer version than [`VERSION`].
const NEWER: &str = "v99.0.0";

const TARGET: &str = "x86_64-unknown-linux-musl";

const TOKEN: &str = "ghp_example123";

/// Tests that replace holo's own binary, each with its own copy.
const COPIES: &[&str] = &[
    "newer",
    "direct",
    "token",
    "bad",
    "readonly",
    "swapped",
    "handoff",
    "resumed",
    "noexec",
    "locked-update",
    "lock-handoff",
];

/// Copies of the built holo, and a directory with a fake `holo-update`, all
/// written before any test spawns a process: writing executables while other
/// threads fork can make exec fail with ETXTBSY.
fn bins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let root = common::process_bin_root("holo-update-bins");
        let holo = assert_cmd::cargo::cargo_bin!("holo");
        for name in COPIES {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::copy(holo, dir.join("holo")).unwrap();
        }
        let path = root.join("path");
        common::write_executable(
            &path.join("holo-update"),
            "#!/bin/sh\necho fake-holo-update\n",
        );
        // Records each call, so a test can show that holo made none.
        common::write_executable(
            &path.join("docker"),
            "#!/bin/sh\necho \"$@\" >> \"$DOCKER_LOG\"\n",
        );
        root
    })
}

/// The copy of holo for test `name`.
fn copy(name: &str) -> PathBuf {
    bins().join(name).join("holo")
}

// ---------------------------------------------------------------- servers

/// Runs before a reply is sent, to change files while holo waits for it.
type Hook = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    hook: Option<Hook>,
}

impl Reply {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
            hook: None,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            hook: None,
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    fn before(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.hook = Some(Arc::new(hook));
        self
    }
}

/// One request a server received: its path and its headers, with lowercase
/// names.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: HashMap<String, String>,
}

type Routes = Arc<Mutex<HashMap<String, Reply>>>;

/// A small HTTP/1.1 server that answers each route with a canned reply and
/// records every request. Unknown paths get 404.
struct Server {
    addr: SocketAddr,
    routes: Routes,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            addr: listener.local_addr().unwrap(),
            routes: Routes::default(),
            seen: Arc::default(),
            stop: Arc::default(),
        };
        let (routes, seen, stop) = (
            server.routes.clone(),
            server.seen.clone(),
            server.stop.clone(),
        );
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    answer(stream, &routes, &seen);
                }
            }
        });
        server
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.to_owned(), reply);
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn paths(&self) -> Vec<String> {
        self.seen().into_iter().map(|seen| seen.path).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

/// Reads at most 16 KiB of request head, and answers with `Connection: close`.
fn answer(mut stream: TcpStream, routes: &Routes, seen: &Mutex<Vec<Seen>>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut head = Vec::new();
    let mut buf = [0; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .unwrap_or_default()
        .to_owned();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let route = path.split('?').next().unwrap_or_default().to_owned();
    seen.lock().unwrap().push(Seen { path, headers });
    let reply = routes
        .lock()
        .unwrap()
        .get(&route)
        .cloned()
        .unwrap_or_else(|| Reply::status(404));
    if let Some(hook) = &reply.hook {
        hook();
    }
    let mut out = format!(
        "HTTP/1.1 {} Reply\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        let _ = write!(out, "{name}: {value}\r\n");
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&reply.body);
}

/// How a release's `SHA256SUMS` looks.
#[derive(Clone, Copy)]
enum Sums {
    Good,
    Wrong,
    Missing,
}

/// The GitHub API and its asset storage on two local ports.
struct Github {
    api: Server,
    storage: Server,
}

impl Github {
    fn new() -> Self {
        Self {
            api: Server::start(),
            storage: Server::start(),
        }
    }

    /// Publishes release `tag` of `repo`, with an archive of `files` for
    /// `binary`. Assets redirect to the storage server unless `direct`.
    fn publish(
        &self,
        repo: &str,
        tag: &str,
        binary: &str,
        files: &[(&str, &[u8])],
        sums: Sums,
        direct: bool,
    ) {
        self.publish_archive(
            repo,
            tag,
            &format!("{binary}-{TARGET}.tar.gz"),
            files,
            sums,
            direct,
        );
    }

    fn publish_templates(&self, repo: &str, tag: &str, files: &[(&str, &[u8])], sums: Sums) {
        self.publish_archive(repo, tag, "holo-templates.tar.gz", files, sums, true);
    }

    fn publish_archive(
        &self,
        repo: &str,
        tag: &str,
        archive_name: &str,
        files: &[(&str, &[u8])],
        sums: Sums,
        direct: bool,
    ) {
        let archive = archive(files);
        let sums_text = match sums {
            Sums::Good => Some(format!("{}  {archive_name}\n", hex(&archive))),
            Sums::Wrong => Some(format!("{}  {archive_name}\n", hex(b"other"))),
            Sums::Missing => None,
        };
        let mut assets = vec![(archive_name.to_owned(), archive)];
        if let Some(text) = sums_text {
            assets.push(("SHA256SUMS".to_owned(), text.into_bytes()));
        }
        let json: Vec<String> = assets
            .iter()
            .map(|(name, _)| {
                format!(
                    r#"{{"name":"{name}","url":"{}/assets/{repo}/{name}"}}"#,
                    self.api.base()
                )
            })
            .collect();
        let latest = format!(r#"{{"tag_name":"{tag}","assets":[{}]}}"#, json.join(","));
        self.api
            .route(&format!("/repos/{repo}/releases/latest"), Reply::ok(latest));
        for (name, body) in assets {
            let path = format!("/assets/{repo}/{name}");
            if direct {
                self.api.route(&path, Reply::ok(body));
            } else {
                let location = format!("{}/{repo}/{name}?sig=secret456", self.storage.base());
                self.api
                    .route(&path, Reply::status(302).header("Location", &location));
                self.storage
                    .route(&format!("/{repo}/{name}"), Reply::ok(body));
            }
        }
    }

    /// Publishes a working release of holo at `tag`, whose binary prints
    /// `new holo`.
    fn publish_holo(&self, tag: &str) {
        self.publish(
            "l3uddz/holo",
            tag,
            "holo",
            &[("holo", b"#!/bin/sh\necho new holo\n")],
            Sums::Good,
            false,
        );
    }

    fn latest(&self, repo: &str, reply: Reply) {
        self.api
            .route(&format!("/repos/{repo}/releases/latest"), reply);
    }

    /// Runs `hook` when holo downloads the archive of `binary` from `repo`,
    /// published with [`Github::publish`] as `body`.
    fn on_download(
        &self,
        repo: &str,
        binary: &str,
        body: &[u8],
        hook: impl Fn() + Send + Sync + 'static,
    ) {
        let archive = format!("/{repo}/{binary}-{TARGET}.tar.gz");
        self.storage.route(&archive, Reply::ok(body).before(hook));
    }
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    encoder.finish().unwrap()
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

// ---------------------------------------------------------------- fixture

struct Fixture {
    sandbox: Sandbox,
    github: Github,
}

impl Fixture {
    fn new() -> Self {
        Self {
            sandbox: Sandbox::new(),
            github: Github::new(),
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.sandbox.path(relative)
    }

    fn plugins(&self) -> PathBuf {
        self.path("data/holo/plugins")
    }

    /// The built holo in a clean environment, pointed at the local API.
    fn holo(&self) -> Command {
        self.holo_at(assert_cmd::cargo::cargo_bin!("holo"))
    }

    /// The holo at `program`, as [`Fixture::holo`] runs it.
    fn holo_at(&self, program: &Path) -> Command {
        let mut cmd = self.sandbox.holo_at(program, &[&bins().join("path")]);
        cmd.env("HOLO_GITHUB_API", self.github.api.base())
            .env("DOCKER_LOG", self.docker_log());
        cmd
    }

    /// The calls the fake `docker` got.
    fn docker_log(&self) -> PathBuf {
        self.path("docker.log")
    }

    /// Writes a managed plugin `name` at `version`, from `repo`. Its binary is
    /// never run, so writing it here can't race an exec.
    fn plugin(&self, name: &str, repo: &str, version: &str) {
        let dir = self.plugins().join(name);
        common::write_executable(&dir.join(format!("holo-{name}")), "#!/bin/sh\necho old\n");
        fs::write(
            dir.join("release.toml"),
            format!("repo = \"{repo}\"\nversion = \"{version}\"\n"),
        )
        .unwrap();
    }

    fn record(&self, name: &str) -> String {
        fs::read_to_string(self.plugins().join(name).join("release.toml")).unwrap()
    }
}

fn original() -> Vec<u8> {
    fs::read(assert_cmd::cargo::cargo_bin!("holo")).unwrap()
}

// ---------------------------------------------------------------- holo update

#[test]
fn a_newer_release_replaces_holo() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    let holo = copy("newer");
    // The new binary finishes the update, so its output is holo's.
    fx.holo_at(&holo)
        .arg("update")
        .assert()
        .success()
        .stdout("new holo\n")
        .stderr(predicate::str::contains(format!(
            "updated holo from {VERSION} to 99.0.0"
        )))
        .stderr(predicate::str::contains(
            "running the new holo 99.0.0 to finish the update",
        ))
        .stderr(predicate::str::contains("· no plugins are installed\n").not());
    Command::new(&holo).assert().success().stdout("new holo\n");
    assert_eq!(
        fs::metadata(&holo).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(fs::read_dir(holo.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn an_equal_release_changes_nothing() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stdout("")
        .stderr(format!(
            "· holo {VERSION} is up to date\n· no plugins are installed\n"
        ));
    assert_eq!(
        fx.github.api.paths(),
        ["/repos/l3uddz/holo/releases/latest"]
    );
}

#[test]
fn check_shows_an_equal_release_only_in_the_table() {
    let fx = Fixture::new();
    fx.current_holo();
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("up to date"))
        .stderr("· no plugins are installed\n");
}

#[test]
fn an_empty_plugins_directory_reports_no_plugins() {
    let fx = Fixture::new();
    fx.current_holo();
    fs::create_dir_all(fx.plugins()).unwrap();
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stdout("")
        .stderr(format!(
            "· holo {VERSION} is up to date\n· no plugins are installed\n"
        ));
}

#[test]
fn an_installed_plugin_reports_its_status() {
    let fx = Fixture::new();
    fx.current_holo();
    fx.plugin("health", "example/holo-health", "1.2.3");
    fx.github.api.route(
        "/repos/example/holo-health/releases/latest",
        Reply::ok(r#"{"tag_name":"v1.2.3","assets":[]}"#),
    );
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stdout("")
        .stderr(format!(
            "· holo {VERSION} is up to date\n· health 1.2.3 is up to date\n"
        ));
}

#[test]
fn check_reports_and_downloads_nothing() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(format!("holo  {VERSION}  -> 99.0.0\n"))
        .stderr("· no plugins are installed\n");
    assert_eq!(
        fx.github.api.paths(),
        ["/repos/l3uddz/holo/releases/latest"]
    );
    assert_eq!(fx.github.storage.paths(), Vec::<String>::new());
}

#[test]
fn a_tag_in_another_form_is_skipped() {
    let fx = Fixture::new();
    fx.github.publish_holo("release-7");
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "skipping the release tag `release-7`",
        ));
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(format!("holo  {VERSION}  invalid tag release-7\n"));
}

#[test]
fn bad_releases_leave_holo_unchanged() {
    type Files<'a> = &'a [(&'a str, &'a [u8])];
    let holo = copy("bad");
    let cases: [(Files<'_>, Sums, &str); 3] = [
        (
            &[("holo", b"x")],
            Sums::Wrong,
            "checksum of `holo-x86_64-unknown-linux-musl.tar.gz` does not match",
        ),
        (
            &[("holo", b"x")],
            Sums::Missing,
            "has no asset `SHA256SUMS`",
        ),
        (
            &[("LICENSE-MIT", b"x")],
            Sums::Good,
            "the archive has no `holo`",
        ),
    ];
    for (files, sums, message) in cases {
        let fx = Fixture::new();
        fx.github
            .publish("l3uddz/holo", NEWER, "holo", files, sums, false);
        fx.holo_at(&holo)
            .arg("update")
            .assert()
            .failure()
            .stderr(predicate::str::contains(message));
        assert!(fs::read(&holo).unwrap() == original(), "{message}");
    }
}

#[test]
fn a_direct_download_installs_too() {
    let fx = Fixture::new();
    fx.github.publish(
        "l3uddz/holo",
        NEWER,
        "holo",
        &[("holo", b"#!/bin/sh\necho direct\n")],
        Sums::Good,
        true,
    );
    let holo = copy("direct");
    fx.holo_at(&holo).arg("update").assert().success();
    Command::new(&holo).assert().success().stdout("direct\n");
    assert_eq!(fx.github.storage.paths(), Vec::<String>::new());
}

#[test]
fn the_token_goes_to_the_api_only() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    fx.holo_at(&copy("token"))
        .env("GITHUB_TOKEN", TOKEN)
        .arg("update")
        .assert()
        .success();
    let bearer = format!("Bearer {TOKEN}");
    let api = fx.github.api.seen();
    assert_eq!(api.len(), 3);
    for seen in &api {
        assert_eq!(
            seen.headers.get("authorization"),
            Some(&bearer),
            "{}",
            seen.path
        );
    }
    let storage = fx.github.storage.seen();
    assert_eq!(storage.len(), 2);
    for seen in &storage {
        assert_eq!(seen.headers.get("authorization"), None, "{}", seen.path);
        assert_eq!(
            seen.headers.get("accept").map(String::as_str),
            Some("application/octet-stream")
        );
    }
}

#[test]
fn trace_output_hides_the_token_and_download_urls() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    let archive = format!("/l3uddz/holo/holo-{TARGET}.tar.gz");
    fx.github.storage.route(&archive, Reply::status(500));
    fx.holo()
        .env("GITHUB_TOKEN", TOKEN)
        .args(["-vv", "update"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "GitHub answered 500 for l3uddz/holo",
        ))
        .stderr(predicate::str::contains(TOKEN).not())
        .stderr(predicate::str::contains("secret456").not());
}

#[test]
fn missing_releases_hint_at_the_token() {
    let fx = Fixture::new();
    fx.holo()
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "GitHub answered 404 for l3uddz/holo: it has no release, or the repository is private; set GITHUB_TOKEN",
        ));
    fx.github.latest("l3uddz/holo", Reply::status(401));
    fx.holo()
        .env("GITHUB_TOKEN", "bogus")
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "GitHub answered 401 for l3uddz/holo: it has no release, or the token is expired",
        ));
}

#[test]
fn tokens_come_from_gh_token_and_holo_env() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    fx.holo()
        .env("GH_TOKEN", "from-gh")
        .args(["update", "--check"])
        .assert()
        .success();
    fx.holo()
        .args(["env", "set", "GITHUB_TOKEN"])
        .write_stdin("from-store")
        .assert()
        .success();
    fx.holo().args(["update", "--check"]).assert().success();
    fx.holo()
        .env("GITHUB_TOKEN", "from-env")
        .env("GH_TOKEN", "from-gh")
        .args(["update", "--check"])
        .assert()
        .success();
    let tokens: Vec<_> = fx
        .github
        .api
        .seen()
        .into_iter()
        .map(|seen| {
            seen.headers
                .get("authorization")
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(
        tokens,
        ["Bearer from-gh", "Bearer from-store", "Bearer from-env"]
    );
}

#[test]
fn rate_limits_stop_the_command() {
    let fx = Fixture::new();
    fx.plugin("alpha", "example/holo-alpha", "1.0.0");
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    fx.github.publish_holo(&format!("v{VERSION}"));
    fx.github.latest(
        "example/holo-alpha",
        Reply::status(403)
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", &reset.to_string()),
    );
    fx.holo()
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "GitHub's rate limit is reached; try again in 10 minutes",
        ))
        .stderr(predicate::str::contains("set GITHUB_TOKEN"))
        .stderr(predicate::str::contains("plugin `alpha`").not());

    fx.github.latest(
        "l3uddz/holo",
        Reply::status(429).header("retry-after", "30"),
    );
    fx.holo()
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains("try again in 30 seconds"));
    assert!(
        !fx.github
            .api
            .paths()
            .iter()
            .skip(2)
            .any(|path| path.contains("alpha"))
    );
}

#[test]
fn an_unwritable_directory_is_named() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    let holo = copy("readonly");
    let dir = holo.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    let writable = fs::File::create(dir.join("probe")).is_ok();
    let assert = fx.holo_at(&holo).arg("update").assert();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    // Root writes anyway, so there is nothing to check.
    if writable {
        return;
    }
    assert.failure().stderr(predicate::str::contains(format!(
        "cannot write to {}",
        dir.display()
    )));
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn a_remote_plain_http_api_is_refused() {
    let fx = Fixture::new();
    fx.holo()
        .env("HOLO_GITHUB_API", "http://192.0.2.1")
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "HOLO_GITHUB_API must be http://127.0.0.1:<port>",
        ));
}

#[test]
fn a_failed_plugin_does_not_stop_the_others() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    fx.plugin("alpha", "example/holo-alpha", "1.0.0");
    fx.plugin("beta", "example/holo-beta", "1.0.0");
    fx.github.publish(
        "example/holo-beta",
        "v1.1.0",
        "holo-beta",
        &[("holo-beta", b"#!/bin/sh\necho beta\n")],
        Sums::Good,
        false,
    );
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "plugin `alpha`: GitHub answered 404 for example/holo-alpha",
        ))
        .stderr(predicate::str::contains("updated beta from 1.0.0 to 1.1.0"));
    assert_eq!(
        fx.record("alpha"),
        "repo = \"example/holo-alpha\"\nversion = \"1.0.0\"\n"
    );
    assert!(fx.record("beta").contains("version = \"1.1.0\""));
    let beta = fs::read_to_string(fx.plugins().join("beta/holo-beta")).unwrap();
    assert_eq!(beta, "#!/bin/sh\necho beta\n");
}

#[test]
fn broken_plugins_fail_update_and_show_in_check() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    fs::create_dir_all(fx.plugins().join("gamma")).unwrap();
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("plugin `gamma` is broken"))
        .stderr(predicate::str::contains("run `holo plugin rm gamma`"));
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(format!("holo   {VERSION}  up to date\ngamma  broken\n"));
}

#[test]
fn update_is_built_in() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("fake-holo-update").not());
}

// ---------------------------------------------------------------- holo plugin

/// Publishes `holo-health` 1.2.0 from `example/holo-health`.
fn publish_health(fx: &Fixture) {
    fx.github.publish(
        "example/holo-health",
        "v1.2.0",
        "holo-health",
        &[("holo-health", b"#!/bin/sh\necho \"health $*\"\n")],
        Sums::Good,
        false,
    );
}

fn entries(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn plugin_add_installs_a_runnable_plugin() {
    let fx = Fixture::new();
    publish_health(&fx);
    fx.holo()
        .args(["plugin", "add", "health", "example/holo-health"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "installed plugin `health` 1.2.0 from example/holo-health",
        ));
    assert_eq!(entries(&fx.plugins()), ["health"]);
    assert_eq!(
        fx.record("health"),
        "repo = \"example/holo-health\"\nversion = \"1.2.0\"\n"
    );
    fx.holo()
        .args(["health", "now"])
        .assert()
        .success()
        .stdout("health now\n");
}

#[test]
fn plugin_add_changes_nothing_when_it_fails() {
    let fx = Fixture::new();
    publish_health(&fx);
    fx.github.publish(
        "example/holo-odd",
        "release-7",
        "holo-odd",
        &[("holo-odd", b"x")],
        Sums::Good,
        false,
    );
    fx.github.publish(
        "example/holo-gone",
        "v1.0.0",
        "holo-gone",
        &[("holo-gone", b"x")],
        Sums::Good,
        false,
    );
    fx.github.storage.route(
        &format!("/example/holo-gone/holo-gone-{TARGET}.tar.gz"),
        Reply::status(500),
    );
    let cases: [(&[&str], &str); 7] = [
        (
            &["docker", "example/holo-health"],
            "`docker` is a built-in command",
        ),
        (
            &["help", "example/holo-health"],
            "`help` is a built-in command",
        ),
        (&["a.b", "example/holo-health"], "invalid plugin name `a.b`"),
        (
            &["health", "nope"],
            "repository `nope` must be `owner/name`",
        ),
        (&["odd", "example/holo-odd"], "the tag `release-7`"),
        (&["gone", "example/holo-gone"], "GitHub answered 500"),
        (
            &["missing", "example/holo-missing"],
            "GitHub answered 404 for example/holo-missing",
        ),
    ];
    for (args, message) in cases {
        fx.holo()
            .args(["plugin", "add"])
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(message));
        assert_eq!(entries(&fx.plugins()), Vec::<String>::new(), "{args:?}");
    }
    fx.plugin("health", "example/holo-health", "1.0.0");
    fx.holo()
        .args(["plugin", "add", "health", "other/repo"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "plugin `health` is already installed",
        ));
    assert!(fx.record("health").contains("1.0.0"));
}

#[test]
fn plugin_add_reports_a_directory_it_cannot_inspect() {
    let fx = Fixture::new();
    let plugins = fx.plugins();
    fs::create_dir_all(plugins.parent().unwrap()).unwrap();
    fs::write(&plugins, "not a directory").unwrap();
    fx.holo()
        .args(["plugin", "add", "health", "example/holo-health"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "failed to inspect {}",
            plugins.join("health").display()
        )))
        .stderr(predicate::str::contains("Not a directory"));
    assert_eq!(fx.github.api.paths(), Vec::<String>::new());
}

#[test]
fn plugin_ls_lists_plugins_in_name_order() {
    let fx = Fixture::new();
    fx.holo()
        .args(["plugin", "ls"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("no plugins are installed"));
    fx.plugin("dns", "example/holo-dns", "0.3.1");
    fx.plugin("health", "example/holo-health", "1.2.0");
    fs::create_dir_all(fx.plugins().join("gamma")).unwrap();
    fs::create_dir_all(fx.plugins().join(".health.add-x")).unwrap();
    fx.holo().args(["plugin", "ls"]).assert().success().stdout(
        "dns     example/holo-dns     0.3.1\ngamma   broken\nhealth  example/holo-health  1.2.0\n",
    );
}

#[test]
fn plugin_rm_removes_installed_and_broken_plugins() {
    let fx = Fixture::new();
    publish_health(&fx);
    fx.holo()
        .args(["plugin", "add", "health", "example/holo-health"])
        .assert()
        .success();
    fs::create_dir_all(fx.plugins().join("gamma")).unwrap();
    for name in ["health", "gamma"] {
        fx.holo()
            .args(["plugin", "rm", name])
            .assert()
            .success()
            .stderr(predicate::str::contains(format!("removed plugin `{name}`")));
    }
    assert_eq!(entries(&fx.plugins()), Vec::<String>::new());
    fx.holo()
        .arg("health")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown command `health`"));
    fx.holo()
        .args(["plugin", "rm", "health"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "plugin `health` is not installed; see `holo plugin ls`",
        ));
}

#[test]
fn plugin_commands_need_a_plugins_directory() {
    let fx = Fixture::new();
    fx.holo()
        .env_remove("XDG_DATA_HOME")
        .args(["plugin", "ls"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("set XDG_DATA_HOME or HOME"));
}

// ---------------------------------------------------------------- races and proxies

#[test]
fn an_update_blocks_plugin_replacement_during_an_earlier_download() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    let alpha = &b"#!/bin/sh\necho alpha\n"[..];
    for (binary, repo, script, direct) in [
        ("holo-alpha", "example/holo-alpha", alpha, false),
        (
            "holo-beta",
            "example/holo-beta",
            &b"#!/bin/sh\necho beta\n"[..],
            false,
        ),
        (
            "holo-beta",
            "other/holo-beta",
            &b"#!/bin/sh\necho other\n"[..],
            true,
        ),
    ] {
        fx.github.publish(
            repo,
            "v1.1.0",
            binary,
            &[(binary, script)],
            Sums::Good,
            direct,
        );
    }
    fx.plugin("alpha", "example/holo-alpha", "1.0.0");
    fx.plugin("beta", "example/holo-beta", "1.0.0");
    let mut rm = fx.holo();
    rm.args(["plugin", "rm", "beta"]);
    let mut add = fx.holo();
    add.args(["plugin", "add", "beta", "other/holo-beta"]);
    let commands = Mutex::new([rm, add]);
    let (send, receive) = mpsc::channel();
    // Hold the alpha download open until both replacement commands finish.
    fx.github.on_download(
        "example/holo-alpha",
        "holo-alpha",
        &archive(&[("holo-alpha", alpha)]),
        move || {
            let outputs = commands.lock().unwrap().each_mut().map(Command::output);
            send.send(outputs).unwrap();
        },
    );
    fx.holo().arg("update").assert().success();
    for output in receive.try_recv().unwrap() {
        let output = output.unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains("another holo command holds the backup lock"),
            "{stderr}"
        );
    }
    assert_eq!(
        fx.record("beta"),
        "repo = \"example/holo-beta\"\nversion = \"1.1.0\"\n"
    );
    fx.holo().arg("beta").assert().success().stdout("beta\n");
}

#[test]
fn a_plugin_replaced_during_the_download_is_left_alone() {
    assert_beta_survives_replacement_during("beta");
}

#[test]
fn a_plugin_replaced_during_an_earlier_download_is_left_alone() {
    assert_beta_survives_replacement_during("alpha");
}

fn assert_beta_survives_replacement_during(download: &str) {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    let script = &b"#!/bin/sh\necho updated\n"[..];
    for name in ["alpha", "beta"] {
        let binary = format!("holo-{name}");
        let repo = format!("example/{binary}");
        fx.plugin(name, &repo, "1.0.0");
        fx.github.publish(
            &repo,
            "v1.1.0",
            &binary,
            &[(&binary, script)],
            Sums::Good,
            false,
        );
    }
    // While holo downloads, the plugin is removed and installed again from
    // another repository: a new directory at the same path.
    let plugins = fx.plugins();
    let binary = format!("holo-{download}");
    fx.github.on_download(
        &format!("example/{binary}"),
        &binary,
        &archive(&[(&binary, script)]),
        move || {
            let dir = plugins.join("beta");
            fs::rename(&dir, plugins.join(".beta.rm-x")).unwrap();
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("holo-beta"), "other\n").unwrap();
            fs::write(
                dir.join("release.toml"),
                "repo = \"other/holo-beta\"\nversion = \"2.0.0\"\n",
            )
            .unwrap();
        },
    );
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "plugin `beta` was replaced while this command ran",
        ));
    assert_eq!(
        fx.record("beta"),
        "repo = \"other/holo-beta\"\nversion = \"2.0.0\"\n"
    );
    assert_eq!(
        fs::read_to_string(fx.plugins().join("beta/holo-beta")).unwrap(),
        "other\n"
    );
}

#[test]
fn holo_replaced_during_the_download_is_left_alone() {
    let fx = Fixture::new();
    let files: &[(&str, &[u8])] = &[("holo", b"#!/bin/sh\necho new holo\n")];
    fx.github
        .publish("l3uddz/holo", NEWER, "holo", files, Sums::Good, false);
    let holo = copy("swapped");
    let (moved, path) = (holo.with_file_name("holo.previous"), holo.clone());
    // While holo downloads, a deployment moves it aside and installs another.
    fx.github
        .on_download("l3uddz/holo", "holo", &archive(files), move || {
            fs::rename(&path, &moved).unwrap();
            fs::write(&path, "deployed\n").unwrap();
        });
    fx.holo_at(&holo)
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "holo was replaced while this command ran",
        ));
    assert_eq!(fs::read_to_string(&holo).unwrap(), "deployed\n");
    assert!(fs::read(holo.with_file_name("holo.previous")).unwrap() == original());
}

#[test]
fn the_test_api_ignores_proxies() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    let mut cmd = fx.holo();
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        cmd.env(name, "http://127.0.0.1:9");
    }
    cmd.env("GITHUB_TOKEN", TOKEN)
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(format!("holo  {VERSION}  up to date\n"));
}

#[test]
fn check_lists_a_plugin_that_failed() {
    let fx = Fixture::new();
    fx.github.publish_holo(&format!("v{VERSION}"));
    fx.plugin("alpha", "example/holo-alpha", "1.0.0");
    // The version column is as wide as its longest value.
    let width = VERSION.len().max("1.0.0".len());
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .code(1)
        .stdout(format!(
            "holo   {VERSION:<width$}  up to date\nalpha  {:<width$}  failed\n",
            "1.0.0"
        ))
        .stderr(predicate::str::contains(
            "plugin `alpha`: GitHub answered 404",
        ));
}

// ---------------------------------------------------------------- templates

/// The Dockflare template's version in the holo under test, read from a
/// file that `holo docker new` writes, so a template change needs no test
/// change.
fn current() -> u32 {
    static VERSION: OnceLock<u32> = OnceLock::new();
    *VERSION.get_or_init(|| {
        // Writes the shared executables first, so this spawn can't race them.
        bins();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("probe");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(".holo-stack"), "").unwrap();
        let config = tmp.path().join("config.toml");
        fs::write(
            &config,
            format!("[stacks]\ninfra = \"{}\"\n", root.display()),
        )
        .unwrap();
        Command::new(assert_cmd::cargo::cargo_bin!("holo"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOLO_CONFIG", &config)
            .env("HOLO_PUBLIC_DOMAIN", "example.com")
            .args(["docker", "new", "probe", "--template", "dockflare"])
            .assert()
            .success();
        let text = fs::read_to_string(root.join("probe/compose.yml")).unwrap();
        let version = text
            .split_once(" version=")
            .and_then(|(_, rest)| rest.split_once(' '))
            .unwrap()
            .0;
        version.parse().unwrap()
    })
}

/// The first line of a managed Dockflare file at `version` for `service`,
/// with the checksum `sha256`.
fn template_header(version: u32, service: &str, sha256: &str) -> String {
    format!(
        "# holo-template: template=dockflare version={version} service={service} sha256={sha256}"
    )
}

/// A managed Dockflare file at `version` whose body is `body`.
fn managed(version: u32, service: &str, body: &str) -> String {
    format!(
        "{}\n{body}",
        template_header(version, service, &hex(body.as_bytes()))
    )
}

/// An old managed file: version 0, unedited.
fn old(service: &str) -> String {
    managed(0, service, "services: {}\n")
}

/// The same file, edited by hand after holo wrote it.
fn edited(service: &str) -> String {
    format!("{}# my change\n", old(service))
}

impl Fixture {
    /// Registers the stack directory `name` with `holo stack add`, after
    /// writing `files` into it.
    fn stack(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = self.path("stacks").join(name);
        for (path, contents) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        self.holo()
            .args(["stack", "add"])
            .arg(&root)
            .assert()
            .success();
        root
    }

    /// Publishes this holo's own version, so the holo step is a no-op.
    fn current_holo(&self) {
        self.github.publish_holo(&format!("v{VERSION}"));
    }

    fn no_docker_calls(&self) {
        assert!(!self.docker_log().exists(), "holo ran docker");
    }
}

fn header_of(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    text.lines().next().unwrap().to_owned()
}

/// Whether `path` holds a current, unedited Dockflare file for `service`.
fn is_current(path: &Path, service: &str) -> bool {
    let text = fs::read_to_string(path).unwrap();
    let (header, body) = text.split_once('\n').unwrap();
    header == template_header(current(), service, &hex(body.as_bytes()))
        && body.contains(&format!("\"{service}-cloudflared\""))
}

#[test]
fn update_rewrites_old_template_files() {
    let fx = Fixture::new();
    fx.current_holo();
    let local = "services: {}\n";
    let root = fx.stack(
        "main",
        &[
            ("dockflare/compose.yml", &old("dockflare")),
            ("dockflare/compose.local.yml", local),
            ("tunnel/compose.yml", &old("tunnel")),
            ("tunnel/.disabled", ""),
        ],
    );
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "updated the dockflare template of main/dockflare from 0 to {}",
            current()
        )))
        .stderr(predicate::str::contains(format!(
            "updated the dockflare template of main/tunnel from 0 to {}",
            current()
        )))
        .stderr(predicate::str::contains("holo docker up main"));
    assert!(is_current(&root.join("dockflare/compose.yml"), "dockflare"));
    assert!(is_current(&root.join("tunnel/compose.yml"), "tunnel"));
    assert_eq!(
        fs::read_to_string(root.join("dockflare/compose.local.yml")).unwrap(),
        local
    );
    assert!(root.join("tunnel/.disabled").is_file());
    fx.no_docker_calls();

    // A second run finds them current.
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "main/dockflare: dockflare {} is up to date",
            current()
        )))
        .stderr(predicate::str::contains("holo docker up").not());
}

#[test]
fn edited_template_files_need_force() {
    let fx = Fixture::new();
    fx.current_holo();
    let root = fx.stack(
        "main",
        &[
            ("mine/compose.yml", &edited("mine")),
            ("other/compose.yml", &old("other")),
        ],
    );
    let mine = root.join("mine/compose.yml");
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("main/mine"))
        .stderr(predicate::str::contains("changed by hand"))
        .stderr(predicate::str::contains("mine/compose.local.yml"))
        .stderr(predicate::str::contains(
            "replaces every edited template file",
        ))
        .stderr(predicate::str::contains("holo update --force"));
    assert_eq!(fs::read_to_string(&mine).unwrap(), edited("mine"));
    assert!(is_current(&root.join("other/compose.yml"), "other"));

    fx.holo().args(["update", "--force"]).assert().success();
    assert!(is_current(&mine, "mine"));
    fx.no_docker_calls();
}

#[test]
fn check_lists_template_files() {
    let fx = Fixture::new();
    fx.current_holo();
    let files = [
        ("a-old/compose.yml", old("a-old")),
        // An equal version is current, edited or not.
        (
            "b-equal/compose.yml",
            managed(current(), "b-equal", "edited\n"),
        ),
        ("c-edited/compose.yml", edited("c-edited")),
        (
            "d-unknown/compose.yml",
            old("d-unknown").replace("template=dockflare", "template=traefik"),
        ),
        ("e-plain/compose.yml", "services: {}\n".to_owned()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, c)| (*p, c.as_str())).collect();
    let root = fx.stack("main", &files);
    let out = fx.holo().args(["update", "--check"]).assert().success();
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    // The table says what is up to date; stderr does not repeat it.
    let stderr = String::from_utf8_lossy(&out.get_output().stderr);
    assert!(!stderr.contains("is up to date"), "{stderr}");
    let rows: Vec<Vec<&str>> = stdout
        .lines()
        .map(|line| {
            line.split("  ")
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect()
        })
        .collect();
    let (to, equal) = (
        format!("-> {}", current()),
        format!("dockflare {}", current()),
    );
    assert_eq!(
        rows,
        [
            vec!["holo", VERSION, "up to date"],
            vec!["main/a-old", "dockflare 0", to.as_str()],
            vec!["main/b-equal", equal.as_str(), "up to date"],
            vec!["main/c-edited", "dockflare 0", "edited"],
            vec!["main/d-unknown", "traefik 0", "unknown template"],
        ],
        "{stdout}"
    );
    for (path, contents) in files {
        assert_eq!(
            fs::read_to_string(root.join(path)).unwrap(),
            contents,
            "{path}"
        );
    }
}

#[test]
fn check_shows_an_edited_file_without_failing() {
    let fx = Fixture::new();
    fx.current_holo();
    fx.stack("main", &[("dockflare/compose.yml", &edited("dockflare"))]);
    let width = "main/dockflare".len() + 2;
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(format!(
            "{:<width$}{VERSION:<13}up to date\n{:<width$}dockflare 0  edited\n",
            "holo", "main/dockflare"
        ));
}

#[test]
fn check_fails_for_a_malformed_header() {
    let fx = Fixture::new();
    fx.current_holo();
    let broken = format!("{}\nservices: {{}}\n", template_header(0, "a$b", "x"));
    fx.stack("main", &[("dockflare/compose.yml", &broken)]);
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .code(1)
        .stdout(predicate::str::ends_with("main/dockflare  failed\n"))
        .stderr(predicate::str::contains("malformed holo-template header"))
        .stderr(predicate::str::contains("a$b").not());
    // Without --check, and even with --force, it is an error too.
    fx.holo().args(["update", "--force"]).assert().code(1);
    assert_eq!(fx.sandbox.read("stacks/main/dockflare/compose.yml"), broken);
}

#[test]
fn check_and_force_conflict() {
    let fx = Fixture::new();
    fx.holo()
        .args(["update", "--check", "--force"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("cannot be used with"));
    assert_eq!(fx.github.api.paths(), Vec::<String>::new());
}

#[test]
fn one_stack_failing_leaves_the_others_updated() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let fx = Fixture::new();
    fx.current_holo();
    let gone = fx.stack("alpha", &[("gone/compose.yml", &old("gone"))]);
    fs::remove_dir_all(&gone).unwrap();
    let bad = fx.stack("beta", &[("fine/compose.yml", &old("fine"))]);
    let plain = "services: {}\n";
    let invalid_service = bad.join(OsStr::from_bytes(b"bad\xff"));
    fs::create_dir(&invalid_service).unwrap();
    fs::write(invalid_service.join("compose.yml"), plain).unwrap();
    let good = fx.stack(
        "gamma",
        &[
            ("plain/compose.yml", plain),
            ("tunnel/compose.yml", &old("tunnel")),
        ],
    );
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "registered stack `alpha` is missing",
        ))
        .stderr(predicate::str::contains("templates of stack `beta`"))
        .stderr(predicate::str::contains("holo docker up beta").not())
        .stderr(predicate::str::contains("holo docker up gamma"));
    assert_eq!(
        header_of(&bad.join("fine/compose.yml")),
        header_of_old("fine")
    );
    assert_eq!(
        fs::read_to_string(good.join("plain/compose.yml")).unwrap(),
        plain
    );
    assert!(is_current(&good.join("tunnel/compose.yml"), "tunnel"));
    fx.no_docker_calls();
}

fn header_of_old(service: &str) -> String {
    old(service).lines().next().unwrap().to_owned()
}

#[test]
fn a_backup_lock_blocks_install_but_allows_update_check() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    let lock = fs::File::create(fx.path("backup.lock")).unwrap();
    lock.try_lock().unwrap();
    let holo = copy("locked-update");
    fx.holo_at(&holo)
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "another holo command holds the backup lock",
        ));
    assert_eq!(fx.github.api.paths(), Vec::<String>::new());
    assert_eq!(fs::read(&holo).unwrap(), original());
    fx.holo_at(&holo)
        .args(["update", "--check"])
        .assert()
        .success()
        .stdout(format!("holo  {VERSION}  -> 99.0.0\n"));
}

#[test]
fn a_backup_lock_blocks_plugin_changes_but_allows_listing() {
    let fx = Fixture::new();
    fx.plugin("beta", "example/holo-beta", "1.0.0");
    let lock = fs::File::create(fx.path("backup.lock")).unwrap();
    lock.try_lock().unwrap();
    for args in [
        &["add", "health", "example/holo-health"][..],
        &["rm", "beta"],
    ] {
        fx.holo()
            .arg("plugin")
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "another holo command holds the backup lock",
            ));
    }
    fx.holo()
        .args(["plugin", "ls"])
        .assert()
        .success()
        .stdout("beta  example/holo-beta  1.0.0\n");
    assert_eq!(fx.github.api.paths(), Vec::<String>::new());
}

#[test]
fn a_self_update_reacquires_the_backup_lock_in_the_new_process() {
    let fx = Fixture::new();
    // A script stands in for a newer release, then runs the installed
    // version in resume mode so it takes the same lock through holo.
    let script = format!("#!/bin/sh\nHOLO_UPDATE_HANDOFF={VERSION} exec \"$RESUME\" \"$@\"\n");
    fx.github.publish(
        "l3uddz/holo",
        NEWER,
        "holo",
        &[("holo", script.as_bytes())],
        Sums::Good,
        false,
    );
    fx.plugin("health", "example/holo-health", "1.2.3");
    let lock = fx.path("backup.lock");
    let observed = Arc::new(AtomicBool::new(false));
    let during_resume = Arc::clone(&observed);
    // Only the resumed process reaches the plugin step.
    fx.github.api.route(
        "/repos/example/holo-health/releases/latest",
        Reply::ok(r#"{"tag_name":"v1.2.3","assets":[]}"#).before(move || {
            let lock = fs::File::open(&lock).unwrap();
            during_resume.store(
                matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)),
                Ordering::SeqCst,
            );
        }),
    );
    fx.holo_at(&copy("lock-handoff"))
        .arg("update")
        .env("RESUME", assert_cmd::cargo::cargo_bin!("holo"))
        .assert()
        .success()
        .stderr(predicate::str::contains("finishing the update"));
    assert!(
        observed.load(Ordering::SeqCst),
        "resumed update did not hold backup.lock"
    );
}

// ---------------------------------------------------------------- hand-off

#[test]
fn a_self_update_hands_off_to_the_new_binary() {
    let fx = Fixture::new();
    let record = fx.path("handoff.txt");
    let script = "#!/bin/sh\necho \"$@\" > \"$RECORD\"\necho \"$HOLO_UPDATE_HANDOFF\" >> \"$RECORD\"\nexit 3\n";
    fx.github.publish(
        "l3uddz/holo",
        NEWER,
        "holo",
        &[("holo", script.as_bytes())],
        Sums::Good,
        false,
    );
    fx.holo_at(&copy("handoff"))
        .args(["-v", "update", "--force"])
        .env("RECORD", &record)
        .assert()
        .code(3);
    assert_eq!(
        fs::read_to_string(&record).unwrap(),
        "-v update --force\n99.0.0\n"
    );
}

#[test]
fn a_resumed_update_skips_holo_and_updates_templates() {
    let fx = Fixture::new();
    let root = fx.stack("main", &[("dockflare/compose.yml", &old("dockflare"))]);
    let holo = copy("resumed");
    fx.holo_at(&holo)
        .arg("update")
        .env("HOLO_UPDATE_HANDOFF", VERSION)
        .assert()
        .success()
        .stderr(
            predicate::str::contains(format!(
                "· holo {VERSION} is installed; finishing the update\n\
                 · no plugins are installed\n\
                 ✓ updated the dockflare template of main/dockflare from 0 to "
            ))
            .and(predicate::str::contains("· no plugins are installed\n").count(1)),
        );
    assert_eq!(fx.github.api.paths(), Vec::<String>::new());
    assert!(is_current(&root.join("dockflare/compose.yml"), "dockflare"));
    assert_eq!(fs::read(&holo).unwrap(), original());
}

#[test]
fn a_hand_off_to_the_wrong_version_fails() {
    let fx = Fixture::new();
    let root = fx.stack("main", &[("dockflare/compose.yml", &old("dockflare"))]);
    fx.holo()
        .arg("update")
        .env("HOLO_UPDATE_HANDOFF", "99.0.0")
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "holo 99.0.0 was installed, but its binary reports version {VERSION}"
        )));
    fx.holo()
        .arg("update")
        .env("HOLO_UPDATE_HANDOFF", "v1$x")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "HOLO_UPDATE_HANDOFF is not a version",
        ))
        .stderr(predicate::str::contains("v1$x").not());
    assert_eq!(fx.github.api.paths(), Vec::<String>::new());
    assert_eq!(
        fs::read_to_string(root.join("dockflare/compose.yml")).unwrap(),
        old("dockflare")
    );
}

#[test]
fn a_new_binary_that_cannot_start_asks_to_run_again() {
    let fx = Fixture::new();
    // execve fails for a missing interpreter, with no fallback to a shell.
    fx.github.publish(
        "l3uddz/holo",
        NEWER,
        "holo",
        &[("holo", b"#!/nonexistent/interpreter\n")],
        Sums::Good,
        false,
    );
    let holo = copy("noexec");
    fx.holo_at(&holo)
        .arg("update")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "holo was updated to 99.0.0, but running the new binary failed; run `holo update` again",
        ));
    assert_eq!(fs::read(&holo).unwrap(), b"#!/nonexistent/interpreter\n");
}

#[test]
fn only_managed_files_behind_links_fail() {
    use std::os::unix::fs::symlink;

    let fx = Fixture::new();
    fx.current_holo();
    let elsewhere = fx.path("elsewhere");
    for (dir, contents) in [
        ("plain", "services: {}\n".to_owned()),
        ("managed", old("managed")),
    ] {
        fs::create_dir_all(elsewhere.join(dir)).unwrap();
        fs::write(elsewhere.join(dir).join("compose.yml"), contents).unwrap();
    }
    let root = fx.stack("main", &[("real/compose.yml", "services: {}\n")]);
    symlink(elsewhere.join("plain"), root.join("plain")).unwrap();
    fx.holo().args(["update", "--check"]).assert().success();
    fx.holo().arg("update").assert().success();

    symlink(elsewhere.join("managed"), root.join("managed")).unwrap();
    fx.holo()
        .args(["update", "--check"])
        .assert()
        .code(1)
        .stdout(predicate::str::ends_with("main/managed  failed\n"));
    fx.holo()
        .args(["update", "--force"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("behind a link"));
    assert_eq!(
        fs::read_to_string(elsewhere.join("managed/compose.yml")).unwrap(),
        old("managed")
    );
}

#[test]
fn check_shows_a_stack_it_cannot_scan() {
    let fx = Fixture::new();
    fx.current_holo();
    let root = fx.stack(
        "main",
        &[("locked/compose.yml", &old("locked")), ("README.md/x", "")],
    );
    // A stray file in the root is no service, and no error.
    fs::remove_dir_all(root.join("README.md")).unwrap();
    fs::write(root.join("README.md"), "notes\n").unwrap();
    fx.holo().args(["update", "--check"]).assert().success();

    // A service directory holo may not enter could hold a managed file.
    let locked = root.join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::metadata(locked.join("compose.yml")).is_ok() {
        // Root enters it anyway, so there is nothing to check.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let out = fx.holo().args(["update", "--check"]).assert().code(1);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    out.stdout(predicate::str::ends_with("\nmain  failed\n"))
        .stderr(predicate::str::contains("templates of stack `main`"));
}

#[test]
fn check_ignores_a_hand_off() {
    let fx = Fixture::new();
    fx.github.publish_holo(NEWER);
    for value in [VERSION, "99.0.0"] {
        fx.holo()
            .args(["update", "--check"])
            .env("HOLO_UPDATE_HANDOFF", value)
            .assert()
            .success()
            .stdout(format!("holo  {VERSION}  -> 99.0.0\n"));
    }
}

// ---------------------------------------------------------- agent guidance

/// A block of holo's agent guidance at `version`.
fn guidance_block(version: u32) -> String {
    format!("<!-- holo-agent-guidance version={version} -->\nold\n<!-- /holo-agent-guidance -->\n")
}

impl Fixture {
    /// Registers a stack `main` in a new git repository `stacks`, whose
    /// `AGENTS.md` is `agents`. Gives the repository folder, or `None`
    /// without `git`.
    fn guidance_repo(&self, agents: &str) -> Option<PathBuf> {
        let repo = self.path("stacks");
        fs::create_dir_all(&repo).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .status();
        match init {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            status => assert!(status.unwrap().success()),
        }
        fs::write(repo.join("AGENTS.md"), agents).unwrap();
        self.stack("main", &[("web/compose.yml", "services: {}\n")]);
        Some(repo.canonicalize().unwrap())
    }
}

#[test]
fn update_refreshes_an_older_guidance_block_and_keeps_the_rest() {
    let fx = Fixture::new();
    fx.current_holo();
    let Some(repo) = fx.guidance_repo(&format!("# Mine\n\n{}After\n", guidance_block(0))) else {
        return;
    };
    let agents = repo.join("AGENTS.md");
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "updated holo's agent guidance in {}",
            agents.display()
        )))
        .stderr(predicate::str::contains(format!(
            "commit the change to {}",
            agents.display()
        )));
    let text = fs::read_to_string(&agents).unwrap();
    assert!(
        text.starts_with("# Mine\n\n<!-- holo-agent-guidance version="),
        "{text}"
    );
    assert!(
        text.ends_with("<!-- /holo-agent-guidance -->\nAfter\n"),
        "{text}"
    );
    assert!(!text.contains("\nold\n"), "{text}");
    assert!(!repo.join("CLAUDE.md").exists());
    fx.no_docker_calls();

    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stderr(predicate::str::contains("is up to date"))
        .stderr(predicate::str::contains("updated holo's agent guidance").not());
}

#[test]
fn update_leaves_agents_md_without_a_block() {
    let fx = Fixture::new();
    fx.current_holo();
    let Some(repo) = fx.guidance_repo("# Mine\n") else {
        return;
    };
    fx.holo().arg("update").assert().success();
    assert_eq!(
        fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "# Mine\n"
    );
    assert!(!repo.join("CLAUDE.md").exists());
}

#[test]
fn update_fails_for_a_malformed_guidance_block() {
    let fx = Fixture::new();
    fx.current_holo();
    let malformed = "<!-- holo-agent-guidance version=0 -->\nno end\n";
    let Some(repo) = fx.guidance_repo(malformed) else {
        return;
    };
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "has a start line without an end line",
        ));
    assert_eq!(
        fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        malformed
    );
}

#[test]
fn check_lists_guidance_blocks() {
    let fx = Fixture::new();
    fx.current_holo();
    let Some(repo) = fx.guidance_repo(&guidance_block(0)) else {
        return;
    };
    let agents = repo.join("AGENTS.md");
    let out = fx.holo().args(["update", "--check"]).assert().success();
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    let row = stdout
        .lines()
        .find(|line| line.starts_with(&agents.display().to_string()))
        .unwrap_or_else(|| panic!("no guidance row: {stdout}"));
    let cells = row
        .split("  ")
        .filter(|cell| !cell.is_empty())
        .map(str::trim)
        .collect::<Vec<_>>();
    assert_eq!(cells[1], "guidance 0", "{row}");
    assert!(cells[2].starts_with("-> "), "{row}");
    assert_eq!(fs::read_to_string(&agents).unwrap(), guidance_block(0));

    fs::write(&agents, "# Mine\n").unwrap();
    let out = fx.holo().args(["update", "--check"]).assert().success();
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(!stdout.contains("AGENTS.md"), "{stdout}");
}

#[test]
fn update_skips_a_missing_stacks_dir_outside_git() {
    let fx = Fixture::new();
    fx.current_holo();
    let srv = fx.path("srv");
    fs::create_dir_all(srv.join("media/web")).unwrap();
    fs::write(srv.join("media/web/compose.yml"), "services: {}\n").unwrap();
    fx.holo()
        .args(["config", "set", "stacks_dir"])
        .arg(&srv)
        .assert()
        .success();
    fx.holo()
        .args(["stack", "add"])
        .arg(srv.join("media"))
        .assert()
        .success();
    fs::remove_dir_all(&srv).unwrap();
    fx.holo()
        .arg("update")
        .assert()
        .success()
        .stderr(predicate::str::contains("agent guidance").not());
    fx.holo().args(["update", "--check"]).assert().success();
}

#[test]
fn update_leaves_a_non_utf8_agents_md_without_markers() {
    let fx = Fixture::new();
    fx.current_holo();
    let Some(repo) = fx.guidance_repo("") else {
        return;
    };
    let agents = repo.join("AGENTS.md");
    fs::write(&agents, b"# Notes \xe9t\xe9\n").unwrap();
    fx.holo().arg("update").assert().success();
    fx.holo().args(["update", "--check"]).assert().success();
    assert_eq!(fs::read(&agents).unwrap(), b"# Notes \xe9t\xe9\n");
}

#[test]
fn update_never_writes_through_a_linked_agents_md() {
    let fx = Fixture::new();
    fx.current_holo();
    let Some(repo) = fx.guidance_repo("") else {
        return;
    };
    let agents = repo.join("AGENTS.md");
    fs::remove_file(&agents).unwrap();
    fs::write(repo.join("notes.md"), "# Mine\n").unwrap();
    std::os::unix::fs::symlink("notes.md", &agents).unwrap();
    fx.holo().arg("update").assert().success();

    fs::write(repo.join("notes.md"), guidance_block(0)).unwrap();
    fx.holo()
        .arg("update")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "is a link, which holo never writes through",
        ));
    assert_eq!(
        fs::read_to_string(repo.join("notes.md")).unwrap(),
        guidance_block(0)
    );
    assert!(agents.is_symlink());
}

#[test]
fn plugin_ls_outputs_valid_json_when_empty_and_populated() {
    let fx = Fixture::new();
    let empty = fx.holo().args(["plugin", "ls", "--json"]).output().unwrap();
    assert!(empty.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&empty.stdout).unwrap(),
        serde_json::json!([])
    );

    fx.github.publish(
        "owner/holo-hello",
        "v1.2.3",
        "holo-hello",
        &[("holo-hello", b"#!/bin/sh\n")],
        Sums::Good,
        false,
    );
    fx.holo()
        .args(["plugin", "add", "hello", "owner/holo-hello"])
        .assert()
        .success();
    let populated = fx.holo().args(["plugin", "ls", "--json"]).output().unwrap();
    assert!(populated.status.success());
    let json: serde_json::Value = serde_json::from_slice(&populated.stdout).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1);
    assert_eq!(json[0]["name"], "hello");
    assert_eq!(json[0]["state"], "installed");
    assert_eq!(json[0]["repo"], "owner/holo-hello");
    assert_eq!(json[0]["version"], "1.2.3");
}

const TEMPLATE_REPOS: &str = "example/first,example/second";
const TEMPLATE_REPO_FIRST: &str = "example/first";
const TEMPLATE_REPO_SECOND: &str = "example/second";
const TEMPLATE_COMPOSE: &[u8] = b"services: {}\n";
const TEMPLATE_TOML: &[u8] = b"description = 'Example app'\n";

fn templates_command(fx: &Fixture) -> Command {
    let mut cmd = fx.holo();
    cmd.env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPOS)
        .args(["docker", "templates"]);
    cmd
}

fn template_list(output: &[u8]) -> Vec<serde_json::Value> {
    serde_json::from_slice(output).unwrap()
}

fn template_names(rows: &[serde_json::Value]) -> Vec<&str> {
    rows.iter()
        .map(|row| row["template"].as_str().unwrap())
        .collect()
}

#[test]
fn docker_templates_orders_repositories_and_qualifies_shadowed_names() {
    let fx = Fixture::new();
    fx.github.publish_templates(
        TEMPLATE_REPO_FIRST,
        "v1.4.0",
        &[
            ("plex/compose.yml", TEMPLATE_COMPOSE),
            ("plex/template.toml", TEMPLATE_TOML),
            ("notes/compose.yml", TEMPLATE_COMPOSE),
        ],
        Sums::Good,
    );
    fx.github.publish_templates(
        TEMPLATE_REPO_SECOND,
        "v2.0.0",
        &[
            ("plex/compose.yml", TEMPLATE_COMPOSE),
            ("plex/template.toml", TEMPLATE_TOML),
            ("notes/compose.yml", TEMPLATE_COMPOSE),
            ("notes/template.toml", TEMPLATE_TOML),
            ("blog/compose.yml", TEMPLATE_COMPOSE),
            ("blog/template.toml", TEMPLATE_TOML),
        ],
        Sums::Good,
    );
    // The release exists, but no listing should read it.
    fx.github.publish_templates(
        "example/unlisted",
        "v2.0.0",
        &[
            ("unlisted/compose.yml", TEMPLATE_COMPOSE),
            ("unlisted/template.toml", TEMPLATE_TOML),
        ],
        Sums::Good,
    );

    let result = templates_command(&fx)
        .arg("--json")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("notes")
                .and(predicate::str::contains(TEMPLATE_REPO_FIRST))
                .and(predicate::str::contains("missing template.toml")),
        );
    let rows = template_list(&result.get_output().stdout);
    assert_eq!(
        template_names(&rows),
        [
            "dockflare",
            "caddy",
            "autoheal",
            "plex",
            "blog",
            "example/second/notes",
            "example/second/plex",
        ]
    );
    assert_eq!(rows[0]["source"], "built-in");
    assert_eq!(
        rows[3],
        serde_json::json!({
            "template": "plex", "source": TEMPLATE_REPO_FIRST,
            "version": "1.4.0", "description": "Example app", "questions": [],
        })
    );
    assert_eq!(
        (rows[6]["source"].as_str(), rows[6]["version"].as_str()),
        (Some(TEMPLATE_REPO_SECOND), Some("2.0.0"))
    );
    assert_eq!(
        fx.github.api.paths(),
        [
            "/repos/example/first/releases/latest",
            "/assets/example/first/holo-templates.tar.gz",
            "/assets/example/first/SHA256SUMS",
            "/repos/example/second/releases/latest",
            "/assets/example/second/holo-templates.tar.gz",
            "/assets/example/second/SHA256SUMS",
        ]
    );
    assert!(!fx.docker_log().exists());
}

#[test]
fn docker_templates_prints_other_repositories_after_a_failure() {
    let fx = Fixture::new();
    fx.github.publish_templates(
        TEMPLATE_REPO_SECOND,
        "v1.4.0",
        &[
            ("notes/compose.yml", TEMPLATE_COMPOSE),
            ("notes/template.toml", TEMPLATE_TOML),
        ],
        Sums::Good,
    );
    let result = templates_command(&fx)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "GitHub answered 404 for example/first",
        ));
    let out = std::str::from_utf8(&result.get_output().stdout).unwrap();
    let names: Vec<_> = out
        .lines()
        .map(|line| line.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        names,
        ["dockflare", "caddy", "autoheal", "example/second/notes"]
    );
    assert!(
        out.lines()
            .last()
            .unwrap()
            .contains("example/second  Example app"),
        "{out}"
    );
}

#[test]
fn docker_templates_makes_no_further_requests_after_a_rate_limit() {
    let fx = Fixture::new();
    fx.github.latest(TEMPLATE_REPO_FIRST, Reply::status(429));
    let result = templates_command(&fx)
        .arg("--json")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("GitHub's rate limit is reached"));
    let rows = template_list(&result.get_output().stdout);
    assert_eq!(template_names(&rows), ["dockflare", "caddy", "autoheal"]);
    assert_eq!(
        fx.github.api.paths(),
        ["/repos/example/first/releases/latest"]
    );
}

#[test]
fn docker_templates_rejects_a_bad_tag_or_checksum() {
    for (tag, sums, reason) in [
        ("latest", Sums::Good, "not vMAJOR.MINOR.PATCH"),
        (
            "v1.4.0",
            Sums::Wrong,
            "checksum of `holo-templates.tar.gz` does not match",
        ),
    ] {
        let fx = Fixture::new();
        fx.github.publish_templates(
            TEMPLATE_REPO_FIRST,
            tag,
            &[
                ("notes/compose.yml", TEMPLATE_COMPOSE),
                ("notes/template.toml", TEMPLATE_TOML),
            ],
            sums,
        );
        let result = templates_command(&fx)
            .env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPO_FIRST)
            .arg("--json")
            .assert()
            .code(1)
            .stderr(predicate::str::contains(reason));
        let rows = template_list(&result.get_output().stdout);
        assert_eq!(template_names(&rows), ["dockflare", "caddy", "autoheal"]);
        assert_eq!(
            fx.github.api.paths().len(),
            if tag == "latest" { 1 } else { 3 }
        );
    }
}

#[test]
fn docker_templates_json_describes_questions_and_excludes_bad_syntax() {
    let fx = Fixture::new();
    let metadata = br#"
description = "Media app"

[[questions]]
name = "expose"
ask = "How should the app be reached?"
type = "choice"
choices = [{ value = "lan", label = "LAN" }, { value = "caddy" }]

[[questions]]
name = "hostname"
ask = "Which hostname?"
type = "text"
example = "example.com"
when = { expose = "caddy" }

[[questions]]
name = "gpu"
ask = "Enable the GPU?"
type = "yes-no"
default = false

[[questions]]
name = "APP_CLAIM"
ask = "Enter the claim"
type = "variable"
secret = true
"#;
    fx.github.publish_templates(
        TEMPLATE_REPO_FIRST,
        "v1.4.0",
        &[
            ("media/compose.yml", b"services:\n  [[ name ]]: {}\n"),
            ("media/template.toml", metadata),
            (
                "bad/compose.yml",
                b"[% for port in ports %]\n[% endfor %]\n",
            ),
            ("bad/template.toml", TEMPLATE_TOML),
        ],
        Sums::Good,
    );
    let result = templates_command(&fx)
        .env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPO_FIRST)
        .arg("--json")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("template \"bad\"").and(predicate::str::contains("line 1")),
        );
    let rows = template_list(&result.get_output().stdout);
    assert_eq!(
        template_names(&rows),
        ["dockflare", "caddy", "autoheal", "media"]
    );
    assert_eq!(rows[0]["questions"], serde_json::json!([]));
    assert_eq!(
        rows[3]["questions"],
        serde_json::json!([
            {
                "name": "expose", "ask": "How should the app be reached?", "type": "choice",
                "choices": [{"value": "lan", "label": "LAN"}, {"value": "caddy"}]
            },
            {
                "name": "hostname", "ask": "Which hostname?", "type": "text",
                "example": "example.com", "when": {"expose": "caddy"}
            },
            {"name": "gpu", "ask": "Enable the GPU?", "type": "yes-no", "default": false},
            {"name": "APP_CLAIM", "ask": "Enter the claim", "type": "variable", "secret": true}
        ])
    );
}
