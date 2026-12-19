//! End-to-end tests of the DNS records of direct routes on `holo docker up`
//! and `down`, against a local server that stands in for the Cloudflare
//! API, and a fake `docker`.
//!
//! Only debug builds read `HOLO_CLOUDFLARE_API`, so these tests would reach
//! the real Cloudflare in a release build and are compiled only in debug
//! builds.
#![cfg(all(unix, debug_assertions))]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use assert_cmd::Command;
use common::Sandbox;
use serde_json::{Value, json};

const TOKEN: &str = "cf-test-token-s3cret";
const IP: &str = "203.0.113.7";
const PLEX: &str =
    r#"{"labels":{"holo.ingress":"direct","holo.port":"32400"},"networks":{"default":null}}"#;
const PUBLIC: &str =
    r#"{"labels":{"holo.ingress":"public","holo.port":"32400"},"networks":{"default":null}}"#;
const NONE: &str = r#"{"labels":{"holo.ingress":"none"},"networks":{"default":null}}"#;
const WEB: &str = r#"{"networks":{"default":null}}"#;

/// Fake `docker`: logs each call with the stack directory. In the stack
/// directory, `.test-resolved.json` answers `config --format json`, and
/// `.test-all.json`, when it exists, answers the read with every profile.
/// A file in `$HOLO_TEST_DIR` makes a step fail or wait: `pull-fails`,
/// `pull-sleeps`, `up-fails`, `down-fails`, `profile-fails`, `config-fails`.
const DOCKER: &str = r#"#!/bin/sh
echo "$(basename "$PWD"): $*" >> "$HOLO_TEST_DIR/docker.log"
case "$*" in
  "context inspect"*) true ;;
  "network ls"*) printf 'bridge\nholo\nholo_direct\nholo_tunnel\n' ;;
  ps*) true ;;
  *"config --services"*) ls "$PWD/app" ;;
  *"--profile * config --format json"*)
    [ -e "$HOLO_TEST_DIR/profile-fails" ] && exit 1
    if [ -e "$PWD/.test-all.json" ]; then cat "$PWD/.test-all.json"; else cat "$PWD/.test-resolved.json"; fi ;;
  *"config --format json"*) [ -e "$HOLO_TEST_DIR/config-fails" ] && exit 1; cat "$PWD/.test-resolved.json" ;;
  *" pull"*)
    [ -e "$HOLO_TEST_DIR/pull-sleeps" ] && sleep 11
    [ -e "$HOLO_TEST_DIR/pull-fails" ] && exit 1; true ;;
  *" up -d"*) [ -e "$HOLO_TEST_DIR/up-fails" ] && exit 1; true ;;
  *" down"*) [ -e "$HOLO_TEST_DIR/down-fails" ] && exit 1; true ;;
  *) true ;;
esac
"#;

fn bins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| common::bin_dir("holo-dns-bins", &[("docker", DOCKER)]))
}

// ------------------------------------------------------------ fake Cloudflare

/// A request the fake saw: method, target, whether `docker compose pull`
/// had run by then, and whether `up -d` or `down` had.
#[derive(Debug, Clone)]
struct Request {
    method: String,
    target: String,
    pulled: bool,
    started: bool,
}

/// What the fake zone holds, and what it saw.
struct Cloudflare {
    dir: PathBuf,
    records: Vec<Value>,
    next: u32,
    /// Methods that get a 403 on DNS records.
    refused: Vec<&'static str>,
    /// What a record becomes right before it is read by its ID, as if the
    /// user changed it after the list; `"gone": true` deletes it.
    changes: Vec<Value>,
    requests: Vec<Request>,
}

impl Cloudflare {
    fn answer(&mut self, method: &str, target: &str, body: &str) -> (u16, Value) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let Some(rest) = path.strip_prefix("/client/v4") else {
            return error(404);
        };
        if rest == "/zones" {
            let zone = if self.dir.join("pending-duplicate-zone").exists() {
                json!([
                    {"id": "zpending", "name": "example.com", "status": "pending", "account": {"id": "a1"}},
                    {"id": "z1", "name": "example.com", "status": "active", "account": {"id": "a1"}}
                ])
            } else {
                json!([{"id": "z1", "name": "example.com", "status": "active", "account": {"id": "a1"}}])
            };
            let found = query.contains("name=example.com&") || query.ends_with("name=example.com");
            return ok(if found { zone } else { json!([]) });
        }
        let Some(records) = rest.strip_prefix("/zones/z1/dns_records") else {
            return error(404);
        };
        if self.refused.contains(&method) {
            return error(403);
        }
        match (method, records.strip_prefix('/')) {
            ("GET", None) => self.list(query),
            ("GET", Some(id)) => {
                if let Some(at) = self.changes.iter().position(|change| change["id"] == id) {
                    let change = self.changes.remove(at);
                    self.records.retain(|record| record["id"] != id);
                    if change["gone"] != true {
                        self.records.push(change);
                    }
                }
                self.records
                    .iter()
                    .find(|record| record["id"] == id)
                    .map_or_else(|| error(404), |record| ok(record.clone()))
            }
            ("POST", None) => self.create(body),
            ("DELETE", Some(id)) => {
                self.records.retain(|record| record["id"] != id);
                ok(json!({"id": id}))
            }
            _ => error(405),
        }
    }

    fn list(&self, query: &str) -> (u16, Value) {
        let filter = |key: &str| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix(&format!("{key}=")))
                .map(decode)
        };
        let items: Vec<Value> = self
            .records
            .iter()
            .filter(|record| {
                let text = |key: &str| record[key].as_str().unwrap_or_default().to_lowercase();
                filter("name.exact").is_none_or(|name| text("name") == name.to_lowercase())
                    && filter("comment.startswith")
                        .is_none_or(|prefix| text("comment").starts_with(&prefix.to_lowercase()))
            })
            .cloned()
            .collect();
        let count = items.len();
        let mut body = ok(json!(items)).1;
        body["result_info"] =
            json!({"page": 1, "total_pages": 1, "count": count, "total_count": count});
        (200, body)
    }

    fn create(&mut self, body: &str) -> (u16, Value) {
        let mut record: Value = serde_json::from_str(body).unwrap();
        self.next += 1;
        record["id"] = json!(format!("new{}", self.next));
        self.records.push(record.clone());
        ok(record)
    }
}

fn ok(result: Value) -> (u16, Value) {
    let mut body = json!({"success": true, "errors": []});
    body["result"] = result;
    (200, body)
}

fn error(status: u16) -> (u16, Value) {
    (
        status,
        json!({"success": false, "errors": [{"code": 10000, "message": "no"}]}),
    )
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&value[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

struct Server {
    addr: SocketAddr,
    state: Arc<Mutex<Cloudflare>>,
}

impl Server {
    fn start(dir: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(Cloudflare {
            dir: dir.to_path_buf(),
            records: Vec::new(),
            next: 0,
            refused: Vec::new(),
            changes: Vec::new(),
            requests: Vec::new(),
        }));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&shared);
                thread::spawn(move || serve(stream, &shared));
            }
        });
        Self { addr, state }
    }
}

fn serve(stream: TcpStream, state: &Mutex<Cloudflare>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let (status, value) = {
        let mut state = state.lock().unwrap();
        let log = fs::read_to_string(state.dir.join("docker.log")).unwrap_or_default();
        state.requests.push(Request {
            method: method.clone(),
            target: target.clone(),
            pulled: log.contains(" pull"),
            started: log.contains(" up -d") || log.contains(" down"),
        });
        state.answer(&method, &target, &String::from_utf8(body).unwrap())
    };
    let text = value.to_string();
    let out = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = reader.into_inner().write_all(out.as_bytes());
}

// ------------------------------------------------------------------ fixture

struct Fixture {
    sandbox: Sandbox,
    server: Server,
}

impl Fixture {
    /// The stack `media` with `plex` and `web`, `public_domain`,
    /// `public_ip` and the token set, and `plex` a direct route, registered
    /// as `media`.
    fn new() -> Self {
        let fx = Self::unregistered();
        fx.register("media");
        fx
    }

    /// [`Fixture::new`] without registering `media`.
    fn unregistered() -> Self {
        let sandbox = Sandbox::new();
        let server = Server::start(sandbox.root());
        let fx = Self { sandbox, server };
        fx.stack("media", &["plex", "web"]);
        fx.resolve("media", &[("plex", PLEX), ("web", WEB)]);
        fx.set("public_domain", "example.com");
        fx.set("public_ip", IP);
        fx.holo()
            .args(["config", "set", "data_dir"])
            .arg(fx.path("appdata"))
            .assert()
            .success();
        fx.holo()
            .args(["env", "set", "CLOUDFLARE_API_TOKEN"])
            .write_stdin(TOKEN)
            .assert()
            .success();
        fx
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.sandbox.path(relative)
    }

    fn write(&self, relative: &str, contents: &str) {
        self.sandbox.write(relative, contents);
    }

    fn stack(&self, name: &str, services: &[&str]) {
        for service in services {
            self.write(&format!("{name}/{service}/compose.yml"), "services: {}\n");
        }
    }

    /// The active configuration of the stack `name`, and with every
    /// profile unless `all` is set apart.
    fn resolve(&self, name: &str, services: &[(&str, &str)]) {
        let body: Vec<String> = services
            .iter()
            .map(|(service, value)| format!("\"{service}\":{value}"))
            .collect();
        self.write(
            &format!("{name}/.test-resolved.json"),
            &format!(
                "{{\"name\":\"{name}\",\"services\":{{{}}}}}",
                body.join(",")
            ),
        );
    }

    fn resolve_all(&self, name: &str, json: &str) {
        self.write(&format!("{name}/.test-all.json"), json);
    }

    fn set(&self, key: &str, value: &str) {
        self.holo()
            .args(["config", "set", key, value])
            .assert()
            .success();
    }

    /// `holo` run outside every stack.
    fn holo(&self) -> Command {
        let mut cmd = self.sandbox.holo(&[bins()]);
        cmd.current_dir(self.sandbox.root())
            .env("HOLO_TEST_DIR", self.sandbox.root())
            .env(
                "HOLO_CLOUDFLARE_API",
                format!("http://{}", self.server.addr),
            );
        cmd
    }

    fn record(&self, record: Value) {
        let mut state = self.server.state.lock().unwrap();
        state.records.push(record);
    }

    /// Makes the record with the ID of `change` become `change` when holo
    /// reads it again.
    fn change_on_read(&self, change: Value) {
        self.server.state.lock().unwrap().changes.push(change);
    }

    fn records(&self) -> Vec<Value> {
        self.server.state.lock().unwrap().records.clone()
    }

    fn requests(&self) -> Vec<Request> {
        self.server.state.lock().unwrap().requests.clone()
    }

    fn dns_requests(&self, method: &str) -> Vec<Request> {
        self.requests()
            .into_iter()
            .filter(|request| request.method == method && request.target.contains("dns_records"))
            .collect()
    }

    fn refuse(&self, methods: &[&'static str]) {
        self.server.state.lock().unwrap().refused = methods.to_vec();
    }

    /// `holo docker up media`.
    fn up(&self) -> (bool, String) {
        run(self.holo().args(["docker", "up", "media"]))
    }

    /// `holo docker down media`.
    fn down(&self) -> (bool, String) {
        run(self.holo().args(["docker", "down", "media"]))
    }

    /// Registers the stack directory `dir`, under its directory name.
    fn register(&self, dir: &str) {
        self.holo()
            .args(["stack", "add"])
            .arg(self.path(dir))
            .assert()
            .success();
    }

    fn docker_log(&self) -> String {
        fs::read_to_string(self.path("docker.log")).unwrap_or_default()
    }
}

fn run(cmd: &mut Command) -> (bool, String) {
    let output = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stderr.contains(TOKEN), "{stderr}");
    assert!(!stderr.contains(IP), "{stderr}");
    (output.status.success(), stderr)
}

/// A record with the marker of `stack` for `service`, pointing at `IP`.
fn marked(id: &str, stack: &str, service: &str) -> Value {
    json!({
        "id": id, "type": "A", "name": format!("{service}.example.com"), "content": IP,
        "proxied": false, "comment": format!("holo: stack={stack} service={service}"),
    })
}

fn warnings(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("! "))
        .collect()
}

// -------------------------------------------------------------------- tests

#[test]
fn up_creates_a_marked_record_once() {
    let fx = Fixture::new();
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("created DNS record plex.example.com for plex"),
        "{stderr}"
    );
    let records = fx.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["type"], "A");
    assert_eq!(records[0]["content"], IP);
    assert_eq!(records[0]["proxied"], false);
    assert_eq!(records[0]["ttl"], 1);
    assert_eq!(records[0]["comment"], "holo: stack=media service=plex");
}

#[test]
fn up_creates_before_the_start_and_only_once() {
    let fx = Fixture::new();
    fx.resolve("media", &[("plex", PLEX), ("web", PUBLIC)]);
    assert!(fx.up().0);
    assert!(!fx.dns_requests("POST")[0].pulled);
    // The zone, holo's own records, the create, then the tunnel name.
    let order: Vec<String> = fx
        .requests()
        .into_iter()
        .map(|request| {
            let query = request
                .target
                .split_once('?')
                .map_or("", |(_, query)| query);
            let first = query.split('&').next().unwrap_or_default();
            format!(
                "{} {}",
                request.method,
                first.split('=').next().unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            "GET name",
            "GET comment.startswith",
            "GET name.exact",
            "POST ",
            "GET name.exact"
        ]
    );
    assert!(fx.requests()[4].target.contains("web.example.com"));
    // The profile read follows the networks.
    let log = fx.docker_log();
    assert!(
        log.find("network ls").unwrap() < log.find("--profile * config --format json").unwrap()
    );

    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert_eq!(fx.dns_requests("POST").len(), 1);
    assert_eq!(fx.records().len(), 1);
}

#[test]
fn up_sends_no_request_without_public_ip_or_token() {
    let fx = Fixture::new();
    fx.holo()
        .args(["config", "unset", "public_ip"])
        .assert()
        .success();
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("public_ip is not set"), "{stderr}");
    assert!(fx.requests().is_empty(), "{:?}", fx.requests());
    assert!(!fx.docker_log().contains("--profile * config --format json"));

    fx.set("public_ip", IP);
    fx.holo()
        .args(["env", "unset", "CLOUDFLARE_API_TOKEN"])
        .assert()
        .success();
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("no CLOUDFLARE_API_TOKEN"), "{stderr}");
    assert_eq!(
        warnings(&stderr)
            .iter()
            .filter(|w| w.contains("DNS"))
            .count(),
        0
    );
    assert!(fx.requests().is_empty());
}

#[test]
fn config_and_disable_send_no_dns_request() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "config", "media"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "disable", "plex"])
        .assert()
        .success();
    fx.holo()
        .args(["docker", "enable", "plex"])
        .assert()
        .success();
    assert!(fx.requests().is_empty(), "{:?}", fx.requests());
}

#[test]
fn up_deletes_the_record_of_a_removed_service_after_the_start() {
    let fx = Fixture::new();
    fx.record(marked("old", "media", "tv"));
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr
            .contains("deleted DNS record tv.example.com of tv, which is no longer a direct route"),
        "{stderr}"
    );
    let deletes = fx.dns_requests("DELETE");
    assert_eq!(deletes.len(), 1);
    assert!(deletes[0].started);
    assert!(!stderr.contains("reconciliation"), "{stderr}");
}

#[test]
fn a_new_empty_stack_does_not_stop_the_delete_of_another_stacks_record() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.path("tools")).unwrap();
    fs::write(fx.path("tools/.holo-stack"), "").unwrap();
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("tools"))
        .assert()
        .success();
    fx.record(marked("old", "media", "tv"));
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("deleted DNS record tv.example.com of tv"),
        "{stderr}"
    );
    assert_eq!(fx.dns_requests("DELETE").len(), 1);
}

#[test]
fn up_keeps_records_of_other_stacks_hosts_and_shapes() {
    let fx = Fixture::new();
    fx.record(marked("a", "other", "tv"));
    let mut elsewhere = marked("b", "media", "tv");
    elsewhere["content"] = json!("192.0.2.10");
    fx.record(elsewhere);
    let mut case = marked("c", "media", "tv");
    case["comment"] = json!("HOLO: stack=media service=tv");
    fx.record(case);
    let mut proxied = marked("d", "media", "radio");
    proxied["proxied"] = json!(true);
    fx.record(proxied);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
}

#[test]
fn a_switch_to_the_tunnel_deletes_before_the_start() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    let deletes = fx.dns_requests("DELETE");
    assert_eq!(deletes.len(), 1);
    assert!(!deletes[0].started, "deleted after the start");
    assert!(
        stderr.contains("if plex is not recreated, restart it or start a reconciliation"),
        "{stderr}"
    );
    assert!(fx.dns_requests("POST").is_empty());
    assert!(!stderr.contains("blocks Dockflare"), "{stderr}");
}

#[test]
fn a_switch_to_no_route_deletes_without_a_dockflare_hint() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.resolve("media", &[("plex", NONE), ("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert_eq!(fx.dns_requests("DELETE").len(), 1);
    assert!(!stderr.contains("Dockflare"), "{stderr}");
}

#[test]
fn a_switch_to_own_dockflare_labels_deletes_before_the_start() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    let own = r#"{"labels":{"dockflare.enable":"true","dockflare.hostname":"plex.example.com"},"networks":{"default":null}}"#;
    fx.resolve("media", &[("plex", own), ("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    let deletes = fx.dns_requests("DELETE");
    assert_eq!(deletes.len(), 1, "{stderr}");
    assert!(!deletes[0].started, "deleted after the start");
    assert!(
        stderr.contains("if plex is not recreated, restart it or start a reconciliation"),
        "{stderr}"
    );
}

#[test]
fn a_record_changed_after_the_list_is_kept() {
    for change in [
        json!({"proxied": true}),
        json!({"comment": "holo: stack=media service=web", "name": "web.example.com"}),
        json!({"comment": "mine now"}),
    ] {
        let fx = Fixture::new();
        fx.record(marked("r1", "media", "plex"));
        let mut changed = marked("r1", "media", "plex");
        for (key, value) in change.as_object().unwrap() {
            changed[key] = value.clone();
        }
        fx.change_on_read(changed.clone());
        fx.resolve("media", &[("plex", NONE), ("web", WEB)]);
        let (ok, stderr) = fx.up();
        assert!(ok, "{stderr}");
        assert!(fx.dns_requests("DELETE").is_empty(), "{change}: {stderr}");
        assert_eq!(fx.records(), [changed], "{change}");
    }
}

#[test]
fn a_record_gone_before_the_read_again_gives_no_warning() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.change_on_read(json!({"id": "r1", "gone": true}));
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    let read_again = fx.dns_requests("GET");
    assert!(
        read_again
            .iter()
            .any(|request| request.target.ends_with("/dns_records/r1"))
    );
    assert_eq!(fx.records(), Vec::<Value>::new());
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    let dns: Vec<&str> = warnings(&stderr)
        .into_iter()
        .filter(|line| line.contains("DNS") || line.contains("CNAME"))
        .collect();
    assert_eq!(dns, Vec::<&str>::new());
}

#[test]
fn a_failed_profile_read_still_switches_active_services() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.record(marked("r2", "media", "old"));
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    fx.write("profile-fails", "");
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    let deletes = fx.dns_requests("DELETE");
    assert_eq!(deletes.len(), 1, "{stderr}");
    assert!(deletes[0].target.ends_with("/r1"));
    assert!(!deletes[0].started);
    assert!(
        stderr.contains("only services of the active configuration were checked"),
        "{stderr}"
    );
    assert_eq!(fx.records(), [marked("r2", "media", "old")]);
}

#[test]
fn a_service_directory_without_its_file_keeps_its_record() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fs::remove_file(fx.path("media/plex/compose.yml")).unwrap();
    fx.resolve("media", &[("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    assert!(stderr.contains("has no compose.yml"), "{stderr}");
}

#[test]
fn a_refused_delete_without_a_tunnel_names_no_dockflare() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.resolve("media", &[("plex", NONE), ("web", WEB)]);
    fx.refuse(&["DELETE"]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("could not delete the DNS record plex.example.com"),
        "{stderr}"
    );
    assert!(!stderr.contains("Dockflare"), "{stderr}");
}

#[test]
fn a_refused_delete_after_the_last_switch_warns_with_the_fix() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    fx.refuse(&["DELETE"]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("could not delete the DNS record plex.example.com"),
        "{stderr}"
    );
    assert!(stderr.contains("blocks Dockflare's CNAME"), "{stderr}");
    assert_eq!(
        stderr
            .matches("start a reconciliation in Dockflare")
            .count(),
        1,
        "{stderr}"
    );
}

#[test]
fn a_tunnel_route_blocked_by_a_record_made_by_hand_warns() {
    let fx = Fixture::new();
    fx.record(json!({"id": "h1", "type": "A", "name": "plex.example.com", "content": "192.0.2.10", "proxied": false, "comment": null}));
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("blocks Dockflare's CNAME"), "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty());
}

#[test]
fn a_switch_from_the_tunnel_waits_for_dockflares_record() {
    let fx = Fixture::new();
    fx.record(json!({"id": "c1", "type": "CNAME", "name": "plex.example.com", "content": "abc.cfargotunnel.com", "proxied": true, "comment": null}));
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("grace period"), "{stderr}");
    assert!(fx.dns_requests("POST").is_empty() && fx.dns_requests("DELETE").is_empty());

    fx.server.state.lock().unwrap().records.clear();
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("created DNS record plex.example.com"),
        "{stderr}"
    );
}

#[test]
fn down_deletes_the_record_of_a_disabled_service_after_the_stop() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.record(marked("r2", "media", "jelly"));
    fx.stack("media", &["jelly"]);
    fx.write("media/plex/.disabled", "");
    let jelly = PLEX;
    fx.resolve("media", &[("jelly", jelly), ("web", WEB)]);
    let (ok, stderr) = fx.down();
    assert!(ok, "{stderr}");
    let deletes = fx.dns_requests("DELETE");
    assert_eq!(deletes.len(), 1, "{stderr}");
    assert!(deletes[0].target.ends_with("/r1"));
    assert!(deletes[0].started);
    assert_eq!(fx.records().len(), 1);
    assert!(fx.dns_requests("POST").is_empty());
}

#[test]
fn down_all_deletes_the_disabled_records_of_each_stack() {
    let fx = Fixture::unregistered();
    fx.stack("tools", &["sonarr", "radarr"]);
    fx.resolve("tools", &[("radarr", PLEX)]);
    fx.write("tools/sonarr/.disabled", "");
    fx.write("media/plex/.disabled", "");
    fx.resolve("media", &[("web", WEB)]);
    fx.record(marked("r1", "media", "plex"));
    fx.record(marked("r2", "tools", "sonarr"));
    fx.record(marked("r3", "tools", "radarr"));
    for name in ["media", "tools"] {
        fx.register(name);
    }
    let (ok, stderr) = run(fx.holo().args(["docker", "down"]));
    assert!(ok, "{stderr}");
    let mut deleted: Vec<String> = fx
        .dns_requests("DELETE")
        .into_iter()
        .map(|request| request.target.rsplit('/').next().unwrap().to_owned())
        .collect();
    deleted.sort();
    assert_eq!(deleted, ["r1", "r2"], "{stderr}");
    assert_eq!(fx.records(), [marked("r3", "tools", "radarr")]);
}

#[test]
fn a_failed_down_deletes_nothing() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.write("media/plex/.disabled", "");
    fx.resolve("media", &[("web", WEB)]);
    fx.write("down-fails", "");
    let (ok, stderr) = fx.down();
    assert!(!ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    assert_eq!(fx.records().len(), 1);
}

#[test]
fn down_without_dns_reads_no_profile() {
    let fx = Fixture::new();
    fx.holo()
        .args(["config", "unset", "public_ip"])
        .assert()
        .success();
    let (ok, stderr) = fx.down();
    assert!(ok, "{stderr}");
    // Only the project folder check reads the configuration.
    let log = fx.docker_log();
    assert!(!log.contains("--profile * config --format json"), "{log}");
    assert_eq!(log.matches("config --format json").count(), 1, "{log}");
    assert!(fx.requests().is_empty());
}

#[test]
fn a_refused_list_warns_for_an_unrouted_direct_service() {
    let fx = Fixture::new();
    let bad_port =
        r#"{"labels":{"holo.ingress":"direct","holo.port":"http"},"networks":{"default":null}}"#;
    fx.resolve("media", &[("plex", bad_port), ("web", WEB)]);
    fx.write("profile-fails", "");
    fx.refuse(&["GET"]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        warnings(&stderr)
            .iter()
            .any(|w| w.contains("could not list holo's DNS records")),
        "{stderr}"
    );
}

#[test]
fn a_failed_profile_read_on_down_deletes_nothing() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "tv"));
    fx.write("profile-fails", "");
    let (ok, stderr) = fx.down();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("not deleting DNS records"), "{stderr}");
    assert!(
        warnings(&stderr)
            .iter()
            .any(|w| w.contains("not deleting DNS records"))
    );
    assert!(fx.dns_requests("DELETE").is_empty());
}

#[test]
fn an_inactive_profile_keeps_its_record() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "tv"));
    fx.stack("media", &["tv"]);
    fx.resolve_all(
        "media",
        &format!(r#"{{"name":"media","services":{{"plex":{PLEX},"tv":{PLEX},"web":{WEB}}}}}"#),
    );
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
}

#[test]
fn a_failed_pull_or_start_deletes_nothing_later() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "tv"));
    fx.write("pull-fails", "");
    let (ok, _) = fx.up();
    assert!(!ok);
    assert!(fx.dns_requests("DELETE").is_empty());

    fs::remove_file(fx.path("pull-fails")).unwrap();
    fx.record(marked("r2", "media", "radio"));
    fx.resolve("media", &[("plex", PLEX), ("radio", NONE), ("web", WEB)]);
    fx.write("up-fails", "");
    let (ok, _) = fx.up();
    assert!(!ok);
    // radio, in the active configuration, went before the start; tv waits.
    let deletes = fx.dns_requests("DELETE");
    assert_eq!(deletes.len(), 1);
    assert!(deletes[0].target.ends_with("/r2"));
}

#[test]
fn a_failed_read_of_the_configuration_sends_no_request() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "tv"));
    fx.write("config-fails", "");
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(fx.requests().is_empty(), "{:?}", fx.requests());
}

#[test]
fn a_missing_permission_warns_and_deploys() {
    let fx = Fixture::new();
    fx.refuse(&["GET", "POST", "DELETE"]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("403"), "{stderr}");
    assert!(stderr.contains("Zone: DNS: Edit"), "{stderr}");
    assert!(stderr.contains("stack is up"), "{stderr}");
}

#[test]
fn a_tunnel_only_stack_stays_quiet_with_a_refused_token() {
    let fx = Fixture::new();
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    fx.refuse(&["GET", "POST", "DELETE"]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(!stderr.contains("403"), "{stderr}");
}

#[test]
fn no_zone_warns_and_deploys() {
    let fx = Fixture::new();
    fx.set("public_domain", "example.org");
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(stderr.contains("could not find the zone"), "{stderr}");
}

#[test]
fn a_moved_service_keeps_its_record_in_either_order() {
    let fx = Fixture::new();
    fx.stack("tools", &["plex"]);
    fx.resolve("tools", &[("plex", PLEX)]);
    fx.register("tools");
    fs::remove_dir_all(fx.path("media/plex")).unwrap();
    fx.resolve("media", &[("web", WEB)]);
    fx.record(marked("r1", "media", "plex"));
    up_in_order(&fx, "media", "tools");
    up_in_order(&fx, "tools", "media");
    // Then switched to the tunnel in its new stack: kept, with a warning.
    fx.resolve("tools", &[("plex", PUBLIC)]);
    let (ok, stderr) = run(fx.holo().args(["docker", "up", "tools"]));
    assert!(ok, "{stderr}");
    assert!(stderr.contains("blocks Dockflare's CNAME"), "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty());
}

/// Runs `holo docker up <first> <second>`, which keeps the record of the
/// moved service.
fn up_in_order(fx: &Fixture, first: &str, second: &str) {
    let (ok, stderr) = run(fx.holo().args(["docker", "up", first, second]));
    assert!(ok, "{stderr}");
    assert!(
        stderr.find(&format!("stack {first}")) < stderr.find(&format!("stack {second}")),
        "{stderr}"
    );
    assert!(
        stderr.contains("the registered stack tools has a service directory plex"),
        "{stderr}"
    );
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    assert!(fx.dns_requests("POST").is_empty(), "{stderr}");
}

#[test]
fn a_registered_link_named_after_the_stack_sends_no_request() {
    let fx = Fixture::new();
    fx.stack("data/media", &["a"]);
    fs::create_dir_all(fx.path("links")).unwrap();
    std::os::unix::fs::symlink(fx.path("data/media"), fx.path("links/link")).unwrap();
    fx.register("links/link");
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("another registered stack has the directory name media"),
        "{stderr}"
    );
    assert!(fx.requests().is_empty());
}

#[test]
fn a_stack_registered_through_its_link_sends_its_requests() {
    let fx = Fixture::unregistered();
    fs::create_dir_all(fx.path("links")).unwrap();
    std::os::unix::fs::symlink(fx.path("media"), fx.path("links/link")).unwrap();
    fx.register("links/link");
    let (ok, stderr) = run(fx.holo().args(["docker", "up", "link"]));
    assert!(ok, "{stderr}");
    assert!(!stderr.contains("directory name"), "{stderr}");
    assert!(!fx.requests().is_empty(), "{stderr}");
}

#[test]
fn down_of_an_empty_stack_deletes_nothing() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    // An empty mount point: no service and no marker.
    for entry in ["plex", "web"] {
        fs::remove_dir_all(fx.path("media").join(entry)).unwrap();
    }
    fs::remove_file(fx.path("media/.holo-stack")).unwrap();
    fx.resolve("media", &[]);
    let (ok, stderr) = fx.down();
    assert!(ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    assert!(
        stderr.contains("the stack has no service or cannot be read"),
        "{stderr}"
    );
}

#[test]
fn down_of_a_stack_without_services_deletes_its_stale_records() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    // `stack add` wrote the marker, so the stack stays one without services.
    for service in ["plex", "web"] {
        fs::remove_dir_all(fx.path("media").join(service)).unwrap();
    }
    fx.resolve("media", &[]);
    let (ok, stderr) = fx.down();
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("deleted DNS record plex.example.com of plex"),
        "{stderr}"
    );
    assert_eq!(fx.dns_requests("DELETE").len(), 1);
}

#[test]
fn a_long_marker_creates_no_record() {
    let fx = Fixture::unregistered();
    let long = "m".repeat(90);
    fx.stack(&long, &["plex"]);
    fx.resolve(&long, &[("plex", PLEX)]);
    fx.register(&long);
    let (ok, stderr) = run(fx.holo().args(["docker", "up", &long]));
    assert!(ok, "{stderr}");
    assert!(stderr.contains("longer than 100 characters"), "{stderr}");
    assert!(fx.dns_requests("POST").is_empty());
}

#[test]
fn a_slow_pull_leaves_the_deadline_of_the_next_phase() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.resolve("media", &[("plex", PUBLIC), ("web", WEB)]);
    fx.write("pull-sleeps", "");
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert_eq!(fx.dns_requests("DELETE").len(), 1, "{stderr}");
}

#[test]
fn down_keeps_dns_records_when_a_service_directory_link_is_broken() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fs::remove_dir_all(fx.path("media/plex")).unwrap();
    std::os::unix::fs::symlink("../unmounted/plex", fx.path("media/plex")).unwrap();
    fx.resolve("media", &[("web", WEB)]);

    // `up` refuses the broken service-directory link before touching DNS.
    let (ok, stderr) = fx.up();
    assert!(!ok, "{stderr}");
    assert!(stderr.contains("is a link to a missing target"), "{stderr}");
    assert!(fx.requests().is_empty(), "{stderr}");

    // `down` succeeds and deletes no DNS record because the stack cannot be read cleanly.
    let (ok, stderr) = fx.down();
    assert!(ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    assert!(
        stderr.contains("the stack has no service or cannot be read"),
        "{stderr}"
    );
}

#[test]
fn up_with_all_profiles_inactive_and_profile_failure_warns_about_active_services() {
    let fx = Fixture::new();
    fx.record(marked("r1", "media", "plex"));
    fx.resolve("media", &[]);
    fx.write("profile-fails", "");

    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert!(fx.dns_requests("DELETE").is_empty(), "{stderr}");
    assert!(
        stderr.contains("only services of the active configuration were checked"),
        "{stderr}"
    );
    assert_eq!(fx.records(), [marked("r1", "media", "plex")]);
}

#[test]
fn non_utf8_regular_file_in_other_stack_does_not_block_dns_cleanup() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let fx = Fixture::new();
    fx.stack("other", &["app"]);
    fx.register("other");
    fs::write(
        fx.path("other").join(OsStr::from_bytes(b"notes-\xff.txt")),
        "ignore",
    )
    .unwrap();
    fs::create_dir(fx.path("other").join(OsStr::from_bytes(b".cache-\xff"))).unwrap();

    fx.record(marked("r1", "media", "old"));
    fx.resolve("media", &[("web", WEB)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert_eq!(fx.dns_requests("DELETE").len(), 1, "{stderr}");
    assert!(fx.records().is_empty(), "{stderr}");
}

#[test]
fn pending_duplicate_zone_is_skipped_for_active_zone() {
    let fx = Fixture::new();
    fx.write("pending-duplicate-zone", "");
    fx.resolve("media", &[("plex", PLEX)]);
    let (ok, stderr) = fx.up();
    assert!(ok, "{stderr}");
    assert_eq!(fx.dns_requests("POST").len(), 1, "{stderr}");
    assert_eq!(fx.records().len(), 1, "{stderr}");
}
