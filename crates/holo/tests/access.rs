//! End-to-end tests of `holo docker access` against a local server that
//! stands in for the Cloudflare API and the route, and a fake `docker`.
//!
//! Only debug builds read `HOLO_CLOUDFLARE_API` and `HOLO_CLOUDFLARE_PROBE`,
//! so these tests would reach the real Cloudflare in a release build and are
//! compiled only in debug builds.
#![cfg(all(unix, debug_assertions))]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use assert_cmd::Command;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN: &str = "cf-test-token-s3cret";
const EMAIL: &str = "me@example.com";
const HOST: &str = "dockflare.example.com";
const IDP_SECRET: &str = "idp-client-s3cret";
const RULES: &str = r#"[{"name":"holo-owner","decision":"allow","include":[{"email":{"email":"me@example.com"}}]}]"#;

/// Fake `docker`: logs each call; `compose config --format json` prints the
/// test's `resolved.json`; `ps` prints the test's `running`, which `stop`
/// removes unless `stop-fails` exists; `up` appends to the local file with
/// `touch-local`, and replaces `resolved.json` with `resolved-later.json`
/// when that exists, and Dockflare's `state.json` with `state-later.json`,
/// as Dockflare would record the route it applied; `up` then fails with
/// `up-fails`. The image step lists `image-containers` and `image-inspect`,
/// which `up` replaces with their `-after` files, finds the images and
/// their tags in `image-tags`, and `image rm` always fails. The project
/// folder check lists `project-folders`. The safety stop commands also
/// record the value of `HOLO_PUBLIC_DOMAIN`.
const DOCKER: &str = r##"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
case "$*" in
  "ps -q --filter label=com.docker.compose.project="*" --filter label=com.docker.compose.service="*|"stop "*)
    printf '%s %s\n' "$1" "$HOLO_PUBLIC_DOMAIN" >> "$HOLO_TEST_DIR/stop-env.log" ;;
esac
case "$*" in
  "context inspect"*) true ;;
  "network ls"*) echo bridge ;;
  "ps -a -q --no-trunc --filter"*) cat "$HOLO_TEST_DIR/image-containers" 2>/dev/null; true ;;
  "ps -a -q --no-trunc") true ;;
  "container inspect"*) cat "$HOLO_TEST_DIR/image-inspect" 2>/dev/null; true ;;
  *"{{json .RepoTags}}"*) cat "$HOLO_TEST_DIR/image-tags" ;;
  "image ls"*) cut -d' ' -f1 "$HOLO_TEST_DIR/image-tags" 2>/dev/null; true ;;
  "image rm"*) exit 1 ;;
  "ps -a --no-trunc --filter"*) cat "$HOLO_TEST_DIR/project-folders" 2>/dev/null; true ;;
  ps*) case "$*" in *"compose.project=$(cat "$HOLO_TEST_DIR/project")"*) cat "$HOLO_TEST_DIR/running" 2>/dev/null ;; esac; true ;;
  stop*) [ -e "$HOLO_TEST_DIR/stop-fails" ] && exit 1; rm -f "$HOLO_TEST_DIR/running" ;;
  *"config --services"*) printf 'dockflare\n' ;;
  *"config --format json"*)
    [ -e "$HOLO_TEST_DIR/interrupt-config" ] && kill -HUP "$PPID"
    cat "$HOLO_TEST_DIR/resolved.json" ;;
  *" up -d"*)
    [ -e "$HOLO_TEST_DIR/interrupt-probe" ] && echo "$PPID" > "$HOLO_TEST_DIR/interrupt-probe"
    [ -e "$HOLO_TEST_DIR/touch-local" ] && echo "# theirs" >> "$HOLO_TEST_DIR/stack/dockflare/compose.local.yml"
    [ -e "$HOLO_TEST_DIR/resolved-later.json" ] && mv "$HOLO_TEST_DIR/resolved-later.json" "$HOLO_TEST_DIR/resolved.json"
    [ -e "$HOLO_TEST_DIR/state-later.json" ] && mv "$HOLO_TEST_DIR/state-later.json" "$HOLO_TEST_DIR/appdata/dockflare/state.json"
    for f in image-containers image-inspect; do
      [ -e "$HOLO_TEST_DIR/$f-after" ] && mv "$HOLO_TEST_DIR/$f-after" "$HOLO_TEST_DIR/$f"
    done
    [ -e "$HOLO_TEST_DIR/up-fails" ] && exit 1
    true ;;
esac
"##;

fn bins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("holo-access-bins-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let docker = dir.join("docker");
        fs::write(&docker, DOCKER).unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        dir
    })
}

// ------------------------------------------------------------ fake Cloudflare

/// A request the fake saw: method, target and `Authorization` header.
type Request = (String, String, Option<String>);

/// The fake's answer: a status, a `Location` and a JSON body.
type Answer = (u16, Option<String>, Value);

/// What the fake account holds, and what it saw.
struct Cloudflare {
    dir: PathBuf,
    account_apps: Vec<Value>,
    zone_apps: Vec<Value>,
    /// Appears in the account's list once `docker compose up` ran.
    dockflare_app: Option<Value>,
    /// The route's answer: a status and a `Location`.
    probe: (u16, Option<String>),
    /// The ID a POST answers with, and whether the app is then listed.
    post_id: &'static str,
    post_listed: bool,
    /// Drop the POST's connection after creating the app.
    post_drops: bool,
    /// The route's hostname is a zone of its own.
    hostname_zone: bool,
    /// The name of the one login method.
    provider_name: &'static str,
    /// After the deployment, the list of the account's applications that
    /// moves `state-delayed.json` over Dockflare's state, as Dockflare
    /// applying a group a little later.
    apply_on_list: Option<usize>,
    lists_after_deploy: usize,
    /// The template's public route: Dockflare's application bypasses
    /// Access and the route answers with Dockflare's own login, before the
    /// deployment and for this many lists and probes after it.
    public_for: Option<usize>,
    probes_after_deploy: usize,
    requests: Vec<Request>,
    posts: Vec<Value>,
}

impl Cloudflare {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            account_apps: Vec::new(),
            zone_apps: Vec::new(),
            dockflare_app: Some(app(
                &format!("DockFlare-{HOST}"),
                HOST,
                &["idp-1"],
                &[EMAIL],
            )),
            probe: (
                302,
                Some("https://team.cloudflareaccess.com/cdn-cgi/access/login/x".to_owned()),
            ),
            post_id: "new-1",
            post_listed: true,
            post_drops: false,
            hostname_zone: false,
            provider_name: "Google",
            apply_on_list: None,
            lists_after_deploy: 0,
            public_for: None,
            probes_after_deploy: 0,
            requests: Vec::new(),
            posts: Vec::new(),
        }
    }

    fn deployed(&self) -> bool {
        fs::read_to_string(self.dir.join("docker.log")).is_ok_and(|log| log.contains(" up -d"))
    }

    fn apps(&self, account: bool) -> Vec<Value> {
        if !account {
            return self.zone_apps.clone();
        }
        let mut apps = self.account_apps.clone();
        if self.public(self.lists_after_deploy) {
            apps.push(public_app());
        } else if self.deployed() {
            apps.extend(self.dockflare_app.clone());
        }
        apps
    }

    /// Whether the route is still public after `count` lists or probes.
    fn public(&self, count: usize) -> bool {
        self.public_for
            .is_some_and(|n| !self.deployed() || count <= n)
    }

    fn apply_later(&mut self) {
        if !self.deployed() {
            return;
        }
        self.lists_after_deploy += 1;
        if self.apply_on_list == Some(self.lists_after_deploy) {
            fs::rename(
                self.dir.join("state-delayed.json"),
                self.dir.join("appdata/dockflare/state.json"),
            )
            .unwrap();
        }
    }

    fn policies(&self, id: &str) -> Value {
        let all = self.apps(true).into_iter().chain(self.zone_apps.clone());
        all.into_iter()
            .find(|app| app["id"] == id)
            .map_or(json!([]), |app| app["policies"].clone())
    }

    fn post(&mut self, body: &str) -> Option<(u16, Value)> {
        let mut created: Value = serde_json::from_str(body).unwrap();
        self.posts.push(created.clone());
        created["id"] = Value::from(self.post_id);
        if self.post_listed {
            self.account_apps.push(created);
        }
        if self.post_drops {
            return None;
        }
        Some((200, ok(&json!({"id": self.post_id}))))
    }

    /// The answer to one request, or `None` to drop the connection.
    fn answer(&mut self, method: &str, target: &str, body: &str) -> Option<Answer> {
        let path = target.split('?').next().unwrap_or_default();
        let query = target.split_once('?').map_or("", |(_, query)| query);
        let json = |value: Value| Some((200, None, value));
        match (method, path) {
            ("GET", "/") => {
                if self.deployed() {
                    self.probes_after_deploy += 1;
                }
                let (status, location) = if self.public(self.probes_after_deploy) {
                    (302, Some("/login".to_owned()))
                } else {
                    self.probe.clone()
                };
                Some((status, location, Value::Null))
            }
            ("GET", "/client/v4/zones") => {
                let name = query.strip_prefix("name=").unwrap_or_default();
                json(ok(
                    &if name == "example.com" || (self.hostname_zone && name == HOST) {
                        json!([{"id": "z-1", "name": name, "status": "active", "account": {"id": "acc-1"}}])
                    } else {
                        json!([])
                    },
                ))
            }
            ("GET", "/client/v4/accounts/acc-1/tokens/verify") => {
                json(ok(&json!({"status": "active"})))
            }
            ("GET", "/client/v4/accounts/acc-1/access/organizations") => json(ok(
                &json!({"auth_domain": "team.cloudflareaccess.com", "allow_authenticate_via_warp": false}),
            )),
            ("GET", "/client/v4/accounts/acc-1/access/identity_providers") => json(page(&json!([
                {"id": "idp-1", "name": self.provider_name, "type": "google", "config": {"client_secret": IDP_SECRET}}
            ]))),
            ("GET", "/client/v4/accounts/acc-1/access/apps") => {
                self.apply_later();
                json(page(&Value::from(self.apps(true))))
            }
            ("GET", "/client/v4/zones/z-1/access/apps") => {
                json(page(&Value::from(self.apps(false))))
            }
            ("POST", "/client/v4/accounts/acc-1/access/apps") => {
                self.post(body).map(|(status, value)| (status, None, value))
            }
            ("GET", policies) if policies.ends_with("/policies") => {
                let id = policies.rsplit('/').nth(1).unwrap_or_default();
                json(page(&self.policies(id)))
            }
            _ => Some((
                404,
                None,
                json!({"success": false, "errors": [{"code": 7003}]}),
            )),
        }
    }
}

fn ok(result: &Value) -> Value {
    json!({"success": true, "errors": [], "result": result})
}

fn page(items: &Value) -> Value {
    let mut body = ok(items);
    body["result_info"] = json!({"page": 1, "per_page": 100, "total_pages": 1});
    body
}

/// A self-hosted application for `uri` with one policy allowing `emails`.
fn app(name: &str, uri: &str, idps: &[&str], emails: &[&str]) -> Value {
    let include: Vec<Value> = emails
        .iter()
        .map(|e| json!({"email": {"email": e}}))
        .collect();
    json!({
        "id": format!("id-{name}"),
        "name": name,
        "type": "self_hosted",
        "domain": uri,
        "destinations": [{"type": "public", "uri": uri}],
        "allowed_idps": idps,
        "policies": [{"name": "p", "decision": "allow", "include": include}],
    })
}

/// Dockflare's application of the template's public route.
fn public_app() -> Value {
    json!({
        "id": format!("id-DockFlare-{HOST}"),
        "name": format!("DockFlare-{HOST}"),
        "type": "self_hosted",
        "domain": HOST,
        "destinations": [{"type": "public", "uri": HOST}],
        "allowed_idps": [],
        "policies": [{"name": "DockFlare-Default-Public-Access-Bypass", "decision": "bypass", "include": [{"everyone": {}}]}],
    })
}

struct Server {
    addr: SocketAddr,
    state: Arc<Mutex<Cloudflare>>,
}

impl Server {
    fn start(dir: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(Cloudflare::new(dir)));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&shared);
                thread::spawn(move || serve(stream, &shared));
            }
        });
        Self { addr, state }
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn with(&self, change: impl FnOnce(&mut Cloudflare)) {
        change(&mut self.state.lock().unwrap());
    }

    fn posts(&self) -> Vec<Value> {
        self.state.lock().unwrap().posts.clone()
    }

    fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().requests.clone()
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
    let (mut auth, mut length) = (None, 0);
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "authorization" => auth = Some(value.trim().to_owned()),
            "content-length" => length = value.trim().parse().unwrap(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = String::from_utf8(body).unwrap();
    let (answer, interrupt) = {
        let mut state = state.lock().unwrap();
        state.requests.push((method.clone(), target.clone(), auth));
        let interrupt = (target == "/").then(|| state.dir.join("interrupt-probe"));
        (state.answer(&method, &target, &body), interrupt)
    };
    if let Some(pid) = interrupt
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse().ok())
        .and_then(Pid::from_raw)
    {
        // Hold the HTTP response until holo exits. Recovery must not wait
        // for the client to finish the request.
        kill_process(pid, Signal::TERM).unwrap();
        let _ = reader.read_to_end(&mut Vec::new());
        return;
    }
    let Some((status, location, value)) = answer else {
        return;
    };
    let text = if value.is_null() {
        String::new()
    } else {
        value.to_string()
    };
    let location = location.map_or_else(String::new, |to| format!("Location: {to}\r\n"));
    let out = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{location}\r\n{text}",
        text.len()
    );
    let _ = reader.into_inner().write_all(out.as_bytes());
}

// ------------------------------------------------------------------ fixture

struct Fixture {
    tmp: TempDir,
    server: Server,
}

impl Fixture {
    /// A stack registered as `infra` with `redis` and `dockflare`
    /// from the template,
    /// `public_domain` set, the token stored, and a resolved configuration
    /// with the route's labels.
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let server = Server::start(tmp.path());
        let fx = Self { tmp, server };
        fx.write("stack/redis/compose.yml", "services: {}\n");
        // Registered under another name than its directory's, so hints
        // show which one they use.
        fx.holo()
            .args(["stack", "add"])
            .arg(fx.path("stack"))
            .args(["--name", "infra"])
            .assert()
            .success();
        fx.holo()
            .args(["config", "set", "public_domain", "example.com"])
            .assert()
            .success();
        // With public_ip and the token, holo docker up would manage DNS
        // records; access must not.
        fx.holo()
            .args(["config", "set", "public_ip", "203.0.113.7"])
            .assert()
            .success();
        fx.holo()
            .args(["docker", "new", "dockflare", "--template", "dockflare"])
            .assert()
            .success();
        // Never the host's own data directory, where a real Dockflare may
        // keep its state.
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
        fx.resolve(&json!({}));
        fx.write("running", "abc123\n");
        fx
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.tmp.path().join(relative)
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn local(&self) -> Option<String> {
        fs::read_to_string(self.path("stack/dockflare/compose.local.yml")).ok()
    }

    fn docker_log(&self) -> String {
        fs::read_to_string(self.path("docker.log")).unwrap_or_default()
    }

    /// Writes `resolved.json`: the `dockflare` service with the template's
    /// labels and the route's, plus `extra` labels and `others` services.
    fn resolve(&self, others: &Value) {
        let mut labels = json!({
            "dockflare.enable": "true",
            "dockflare.hostname": HOST,
            "dockflare.service": "http://dockflare:5000",
            "dockflare.access.groups": "",
            "dockflare.access.policy": "custom",
            "dockflare.access.custom_rules": RULES,
            "dockflare.access.allowed_idps": "idp-1",
            "holo.managed": "true",
        });
        let mut services = json!({
            "dockflare": {
                "container_name": "dockflare",
                "networks": {"dockflare_internal": {"aliases": ["ui"]}},
                "ports": [{"target": 5000, "host_ip": "127.0.0.1", "published": "5000"}],
                "volumes": [{
                    "type": "bind",
                    "source": self.path("appdata/dockflare"),
                    "target": "/app/data",
                }],
                "environment": others.get("environment").cloned().unwrap_or_else(|| json!({"TZ": "UTC"})),
            }
        });
        if let Some(extra) = others.get("labels") {
            for (key, value) in extra.as_object().unwrap() {
                labels[key] = value.clone();
            }
        }
        services["dockflare"]["labels"] = labels;
        for (name, value) in others
            .get("services")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            services[name] = value.clone();
        }
        let name = others
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("stack");
        self.write("project", name);
        self.write(
            "resolved.json",
            &json!({"name": name, "services": services}).to_string(),
        );
    }

    /// `holo` run outside every stack.
    fn holo(&self) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("holo"));
        cmd.current_dir(self.tmp.path())
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bins().display()))
            .env("HOLO_TEST_DIR", self.tmp.path())
            .env("HOLO_CONFIG", self.path("config.toml"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("HOLO_CLOUDFLARE_API", self.server.base())
            .env("HOLO_CLOUDFLARE_PROBE", self.server.base())
            .env("TUNNEL_TOKEN", "t")
            .env("TUNNEL_ID", "i");
        cmd
    }

    fn access(&self, extra: &[&str]) -> Command {
        let mut cmd = self.holo();
        cmd.args(["docker", "access", "dockflare", "--email", EMAIL])
            .args(extra);
        cmd
    }
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Runs `cmd`, expecting failure, and gives stderr.
fn fails(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(!output.status.success(), "{}", stderr(&output));
    stderr(&output)
}

/// Runs `cmd`, expecting success, and gives stderr.
fn succeeds(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stdout.is_empty() || !String::from_utf8_lossy(&output.stdout).contains(EMAIL));
    stderr(&output)
}

// -------------------------------------------------------------- read-only

#[test]
fn needs_a_token_and_names_its_permissions() {
    let fx = Fixture::new();
    fx.holo()
        .args(["env", "unset", "CLOUDFLARE_API_TOKEN"])
        .assert()
        .success();
    let err = fails(&mut fx.access(&["--check"]));
    assert!(err.contains("holo env set CLOUDFLARE_API_TOKEN"), "{err}");
    assert!(
        err.contains("Zone: Access: Apps and Policies: Read"),
        "{err}"
    );
    assert_eq!(fx.server.requests().len(), 0);
}

#[test]
fn refuses_a_service_of_a_disabled_stack() {
    let fx = Fixture::new();
    fx.holo()
        .args(["stack", "disable", "infra"])
        .assert()
        .success();
    let err = fails(&mut fx.access(&["--check"]));
    assert!(
        err.contains("stack `infra` is disabled; run `holo stack enable infra` first"),
        "{err}"
    );
    assert_eq!(fx.server.requests().len(), 0);
}

#[test]
fn refuses_a_plain_service_and_extra_labels() {
    let fx = Fixture::new();
    let err = fails(
        fx.holo()
            .args(["docker", "access", "redis", "--email", EMAIL]),
    );
    assert!(
        err.contains("unedited service from the Dockflare template"),
        "{err}"
    );
    fx.write(
        "stack/dockflare/compose.local.yml",
        "services:\n  dockflare:\n    labels:\n      dockflare.0.hostname: \"admin.example.com\"\n",
    );
    let err = fails(&mut fx.access(&["--check"]));
    assert!(err.contains("`dockflare.0.hostname`"), "{err}");
    let err = fails(fx.holo().args([
        "docker",
        "access",
        "dockflare",
        "--email",
        "a$b@example.com",
    ]));
    assert!(
        err.contains("not a plain email address") && !err.contains("a$b"),
        "{err}"
    );
    assert_eq!(fx.server.requests().len(), 0);
}

#[test]
fn refuses_an_edited_service_and_a_zone_for_the_hostname() {
    let fx = Fixture::new();
    fx.server.with(|cf| cf.hostname_zone = true);
    let err = fails(&mut fx.access(&["--check"]));
    assert!(err.contains("is a Cloudflare zone of its own"), "{err}");

    let compose = fx.path("stack/dockflare/compose.yml");
    let mut text = fs::read_to_string(&compose).unwrap();
    text.push_str("# mine\n");
    fs::write(&compose, text).unwrap();
    let err = fails(&mut fx.access(&["--check"]));
    assert!(
        err.contains("unedited service from the Dockflare template"),
        "{err}"
    );
}

#[test]
fn checks_a_fresh_account_without_changing_anything() {
    let fx = Fixture::new();
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(
        err.contains("zone example.com (zone ID z-1) of the account acc-1"),
        "{err}"
    );
    assert!(
        err.contains("plan: create a wildcard Access application for *.example.com"),
        "{err}"
    );
    assert!(
        err.contains("not verified: the route does not use these Access labels yet"),
        "{err}"
    );
    assert!(err.contains("m***@example.com"), "{err}");
    assert_eq!(fx.server.posts().len(), 0);
    assert_eq!(fx.local(), None);
    assert_eq!(fx.docker_log(), "");
    assert!(
        fx.server
            .requests()
            .iter()
            .all(|(_, _, auth)| auth.as_deref() == Some(&format!("Bearer {TOKEN}")))
    );
}

#[test]
fn stops_at_unsafe_applications() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.account_apps
            .push(app("admin", HOST, &["idp-1"], &[EMAIL, "you@example.com"]));
    });
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("`admin`") && err.contains("delete it first") && !err.contains("you@"),
        "{err}"
    );
    assert_eq!(fx.server.posts().len(), 0);

    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.zone_apps.push(app(
            "api",
            "dockflare.example.com/api",
            &["idp-1"],
            &[EMAIL],
        ));
    });
    let err = fails(&mut fx.access(&["--check"]));
    assert!(err.contains("`api` covers a path"), "{err}");
}

#[test]
fn needs_a_terminal_or_yes() {
    let fx = Fixture::new();
    let err = fails(&mut fx.access(&[]));
    assert!(err.contains("run it in a terminal, or pass --yes"), "{err}");
    assert_eq!(fx.server.posts().len(), 0);
    assert_eq!(fx.local(), None);
}

// ---------------------------------------------------------------- changes

/// The route's probes carry no `Authorization` header.
fn assert_probes_carry_no_token(fx: &Fixture) {
    let probes: Vec<_> = fx
        .server
        .requests()
        .into_iter()
        .filter(|(_, target, _)| target == "/")
        .collect();
    assert_ne!(probes.len(), 0);
    assert!(probes.iter().all(|(_, _, auth)| auth.is_none()));
}

/// Runs the first setup and checks what it created, wrote and ran; gives
/// the local file.
fn first_run(fx: &Fixture) -> String {
    let err = succeeds(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("verified: dockflare.example.com asks for the Cloudflare Access login"),
        "{err}"
    );
    let posts = fx.server.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["domain"], "*.example.com");
    assert_eq!(posts[0]["allowed_idps"], json!(["idp-1"]));
    assert_eq!(
        posts[0]["policies"][0]["include"],
        json!([{"email": {"email": EMAIL}}])
    );
    let local = fx.local().unwrap();
    let rules = RULES.replace('"', "\\\"");
    let expected = format!(
        "services:\n  \"dockflare\":\n    labels:\n      \"dockflare.enable\": \"true\"\n      \
         \"dockflare.access.groups\": \"\"\n      \"dockflare.access.policy\": \"custom\"\n      \
         \"dockflare.access.custom_rules\": \"{rules}\"\n      \"dockflare.access.allowed_idps\": \"idp-1\"\n"
    );
    assert_eq!(local, expected);
    let log = fx.docker_log();
    assert!(
        log.contains(" pull") && log.contains(" up -d --remove-orphans"),
        "{log}"
    );
    assert!(!log.contains("stop"), "{log}");
    assert_probes_carry_no_token(fx);
    assert_no_dns_request(fx);
    local
}

/// The deploy of `holo docker access` leaves DNS records alone.
fn assert_no_dns_request(fx: &Fixture) {
    let requests = fx.server.requests();
    let dns: Vec<_> = requests
        .iter()
        .filter(|(_, target, _)| target.contains("dns_records"))
        .collect();
    assert!(dns.is_empty(), "{dns:?}");
}

#[test]
fn sets_up_the_route_then_reruns_and_checks() {
    let fx = Fixture::new();
    let local = first_run(&fx);
    let err = succeeds(&mut fx.access(&["--yes"]));
    assert!(err.contains("already set"), "{err}");
    assert_eq!(fx.local().unwrap(), local);
    assert_eq!(fx.server.posts().len(), 1);
    assert_eq!(fx.docker_log().matches(" up -d").count(), 2);

    let probes = |fx: &Fixture| {
        let requests = fx.server.requests().into_iter();
        requests.filter(|(_, target, _)| target == "/").count()
    };
    assert!(
        err.contains("plan: deploy the stack, then check the route"),
        "{err}"
    );
    let before = probes(&fx);
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(
        err.contains("plan: nothing to change")
            && !err.contains("plan: deploy")
            && err.contains("verified: dockflare.example.com asks for the Cloudflare Access login"),
        "{err}"
    );
    assert_eq!(probes(&fx), before + 1);
}

#[test]
fn checks_only_a_literal_route_switch() {
    let fx = Fixture::new();
    fx.write(
        "stack/dockflare/compose.local.yml",
        "services:\n  dockflare:\n    labels:\n      dockflare.enable: \"${ENABLE_UI}\"\n",
    );
    let err = fails(&mut fx.access(&["--check"]));
    assert!(err.contains("cannot tell whether the route is on"), "{err}");
}

#[test]
fn checks_nothing_while_the_route_is_turned_off() {
    let fx = Fixture::new();
    fx.write(
        "stack/dockflare/compose.local.yml",
        "services:\n  dockflare:\n    labels:\n      dockflare.enable: \"false\"\n",
    );
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(err.contains("not verified: the route is off"), "{err}");
    assert_eq!(fx.docker_log(), "");
}

#[test]
fn stops_the_ui_when_the_route_answers_without_a_login() {
    let fx = Fixture::new();
    fx.server.with(|cf| cf.probe = (200, None));
    let err = fails(fx.access(&["--yes"]).arg("-v"));
    assert!(
        err.contains("answered 200 without the Cloudflare Access login"),
        "{err}"
    );
    assert!(err.contains("holo stopped the UI"), "{err}");
    assert!(
        err.contains("run `holo docker up infra` once the cause is fixed"),
        "{err}"
    );
    let log = fx.docker_log();
    assert!(log.contains("ps -q --filter label=com.docker.compose.project=stack --filter label=com.docker.compose.service=dockflare"), "{log}");
    assert!(log.contains("stop abc123"), "{log}");
    assert_eq!(
        fs::read_to_string(fx.path("stop-env.log")).unwrap(),
        "ps example.com\nstop example.com\nps example.com\n"
    );
    assert_eq!(fx.local(), None);
}

#[test]
fn stops_the_ui_of_the_project_compose_resolved() {
    let fx = Fixture::new();
    fx.resolve(&json!({"name": "edge"}));
    fx.server.with(|cf| cf.probe = (200, None));
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("holo stopped the UI"), "{err}");
    let log = fx.docker_log();
    assert!(
        log.contains("label=com.docker.compose.project=edge "),
        "{log}"
    );
    assert!(log.contains("stop abc123"), "{log}");
}

#[test]
fn stops_the_ui_when_the_files_change_during_the_deployment() {
    let fx = Fixture::new();
    let checked = fs::read_to_string(fx.path("resolved.json")).unwrap();
    fx.resolve(&json!({"services": {"side": {"labels": {"dockflare.service": "http://ui:5000"}}}}));
    fs::rename(fx.path("resolved.json"), fx.path("resolved-later.json")).unwrap();
    fx.write("resolved.json", &checked);
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("changed during the deployment"), "{err}");
    assert!(err.contains("holo stopped the UI"), "{err}");
    let probes = fx
        .server
        .requests()
        .into_iter()
        .filter(|(_, target, _)| target == "/");
    assert_eq!(probes.count(), 0);
}

#[test]
fn stops_the_ui_when_the_deployment_fails_after_it_started() {
    let fx = Fixture::new();
    fx.write("up-fails", "");
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("holo stopped the UI"), "{err}");
    assert!(fx.docker_log().contains("stop abc123"));
    assert_eq!(fx.local(), None);
}

#[test]
fn stops_the_ui_and_restores_labels_when_interrupted_during_verification() {
    let fx = Fixture::new();
    let original = "services:\n  dockflare:\n    labels:\n      dockflare.enable: 'false'\n";
    fx.write("stack/dockflare/compose.local.yml", original);
    fx.write("interrupt-probe", "");
    let output = fx
        .access(&["--yes"])
        .timeout(Duration::from_secs(10))
        .assert()
        .code(143);
    let err = stderr(output.get_output());
    assert!(err.contains("interrupted by SIGTERM"), "{err}");
    assert!(err.contains("holo stopped the UI (dockflare)"), "{err}");
    assert!(
        err.contains("restored") && err.contains("compose.local.yml"),
        "{err}"
    );
    assert!(!err.contains("verified:"), "{err}");
    assert!(fx.docker_log().contains("stop abc123"));
    assert!(!fx.path("running").exists());
    assert_eq!(fx.local().as_deref(), Some(original));
}

#[test]
fn restores_files_without_stopping_the_ui_when_interrupted_before_deployment() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.account_apps
            .push(app("wild", "*.example.com", &["idp-1"], &[EMAIL]));
    });
    let original = "# old generated file\n";
    fx.write("stack/.compose.auto.yml", original);
    fx.write("interrupt-config", "");
    let output = fx
        .access(&["--yes"])
        .timeout(Duration::from_secs(10))
        .assert()
        .code(129);
    let err = stderr(output.get_output());
    assert!(err.contains("interrupted by SIGHUP"), "{err}");
    assert!(err.contains("holo started nothing"), "{err}");
    let log = fx.docker_log();
    assert!(!log.contains(" up -d") && !log.contains("stop"), "{log}");
    assert_eq!(fx.local(), None);
    assert_eq!(
        fs::read_to_string(fx.path("stack/.compose.auto.yml")).unwrap(),
        original
    );
    assert!(!fx.path("stack/.compose.auto.labels.yml").exists());
    assert_eq!(fx.server.posts(), Vec::<Value>::new());
}

#[test]
fn a_refused_image_removal_does_not_stop_the_ui() {
    let fx = Fixture::new();
    let image = |digit: &str| format!("sha256:{}", digit.repeat(64));
    let row = |container: &str, id: &str| {
        format!(
            "{container} {id} False example/dockflare:1 {}\n",
            fx.path("stack").display()
        )
    };
    fx.write("image-containers", "old\n");
    fx.write("image-inspect", &row("old", &image("1")));
    fx.write("image-containers-after", "new\n");
    fx.write("image-inspect-after", &row("new", &image("2")));
    fx.write("image-tags", &format!("{} []\n", image("1")));
    succeeds(&mut fx.access(&["--yes"]));
    let log = fx.docker_log();
    assert!(
        log.contains(&format!("image rm --no-prune {}", image("1"))),
        "{log}"
    );
    assert!(!log.contains("stop"), "{log}");
    assert!(fx.local().is_some());
}

#[test]
fn says_when_the_ui_may_still_run_or_the_file_changed() {
    let fx = Fixture::new();
    fx.server.with(|cf| cf.probe = (200, None));
    fx.write("stop-fails", "");
    fx.write("touch-local", "");
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("the UI may still be running"), "{err}");
    assert!(err.contains("`docker stop dockflare`"), "{err}");
    assert!(err.contains("did not restore"), "{err}");
    assert!(fx.local().unwrap().contains("# theirs"));
}

#[test]
fn stops_the_ui_when_dockflares_application_differs() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.dockflare_app = Some(app(
            &format!("DockFlare-{HOST}"),
            HOST,
            &["idp-2"],
            &[EMAIL],
        ));
    });
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("other login methods"), "{err}");
    assert!(err.contains("holo stopped the UI"), "{err}");
}

#[test]
fn checks_a_route_that_is_on_without_stopping_it() {
    let fx = Fixture::new();
    succeeds(&mut fx.access(&["--yes"]));
    fs::remove_file(fx.path("docker.log")).unwrap();
    // The Dockflare app stays listed, as after a real deployment.
    fx.server.with(|cf| {
        cf.account_apps.extend(cf.dockflare_app.take());
        cf.probe = (200, None);
    });
    let err = fails(&mut fx.access(&["--check"]));
    assert!(err.contains("docker stop dockflare"), "{err}");
    assert_eq!(fx.docker_log(), "");
}

#[test]
fn refuses_another_route_to_the_ui() {
    let fx = Fixture::new();
    fx.resolve(&json!({"services": {"side": {"labels": {"dockflare.service": "http://UI:5000"}}}}));
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("`side`") && err.contains("started nothing"),
        "{err}"
    );
    assert!(!fx.docker_log().contains(" up -d"));
    assert_eq!(fx.local(), None);
}

#[test]
fn refuses_a_project_that_another_folder_uses() {
    let fx = Fixture::new();
    let other = fx.path("other/stack");
    fs::create_dir_all(&other).unwrap();
    fs::write(
        fx.path("project-folders"),
        format!("c1 {}\n", other.display()),
    )
    .unwrap();
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(
        err.contains(&format!("containers of {}", other.display()))
            && err.contains("started nothing"),
        "{err}"
    );
    let log = fx.docker_log();
    assert!(log.contains("ps -a --no-trunc --filter"), "{log}");
    assert!(!log.contains(" up -d") && !log.contains("stop"), "{log}");
    assert_eq!(fx.local(), None);
    // The generated files are as they were: here, missing.
    for file in [
        ".compose.auto.yml",
        ".compose.auto.labels.yml",
        ".compose.auto.ingress.yml",
    ] {
        assert!(!fx.path("stack").join(file).exists(), "{file}");
    }
}

#[test]
fn a_refused_check_puts_back_the_generated_files() {
    let fx = Fixture::new();
    fs::write(fx.path("stack/.compose.auto.yml"), "# old\n").unwrap();
    fs::write(fx.path("stack/compose.auto.yml"), "# former\n").unwrap();
    fx.resolve(&json!({"labels": {"dockflare.0.hostname": "admin.example.com"}}));
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("started nothing"), "{err}");
    assert_eq!(
        fs::read_to_string(fx.path("stack/.compose.auto.yml")).unwrap(),
        "# old\n"
    );
    assert_eq!(
        fs::read_to_string(fx.path("stack/compose.auto.yml")).unwrap(),
        "# former\n"
    );
    assert!(!fx.path("stack/.compose.auto.ingress.yml").exists());
}

#[test]
fn refuses_an_extra_route_label_in_the_stack() {
    let fx = Fixture::new();
    fx.resolve(&json!({"labels": {"dockflare.0.hostname": "admin.example.com"}}));
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("dockflare.0.hostname") && err.contains("started nothing"),
        "{err}"
    );
    assert!(!fx.docker_log().contains(" up -d"));
    assert_eq!(fx.local(), None);
}

#[test]
fn stops_when_the_new_backstop_cannot_be_read_back() {
    let fx = Fixture::new();
    fx.server.with(|cf| cf.post_listed = false);
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("created the wildcard Access application and changed nothing else"),
        "{err}"
    );
    assert_eq!(fx.local(), None);
    assert_eq!(fx.docker_log(), "");

    let fx = Fixture::new();
    fx.server.with(|cf| cf.post_drops = true);
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(err.contains("may exist now"), "{err}");
    assert_eq!(fx.server.posts().len(), 1);
    assert_eq!(fx.local(), None);
    assert_eq!(fx.docker_log(), "");
}

#[test]
fn reuses_a_safe_backstop() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.account_apps
            .push(app("wild", "*.example.com", &["idp-1"], &[EMAIL]));
    });
    let err = succeeds(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("using the existing wildcard Access application id-wild"),
        "{err}"
    );
    assert_eq!(fx.server.posts().len(), 0);
}

/// The template's route is public: Dockflare has its own bypass
/// application for the hostname, and the backstop is in both lists and
/// offers every login method. holo waits for Dockflare to replace it.
#[test]
fn makes_the_public_route_of_the_template_private() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        let wild = app("wild", "*.example.com", &[], &[EMAIL]);
        cf.account_apps.push(wild.clone());
        cf.zone_apps.push(wild);
        cf.public_for = Some(1);
    });
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(
        err.contains("Dockflare's Access application for dockflare.example.com does not match yet")
            && err.contains("not verified: the route does not use these Access labels yet"),
        "{err}"
    );
    let err = succeeds(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("waiting for dockflare.example.com: it still answers 302 without a login")
            && err.contains("verified: dockflare.example.com asks for the Cloudflare Access login"),
        "{err}"
    );
    assert_eq!(fx.server.posts().len(), 0);
    assert!(!fx.docker_log().contains("stop"));
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(err.contains("verified: dockflare.example.com"), "{err}");
}

#[test]
fn reuses_a_backstop_that_offers_every_login_method() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.account_apps
            .push(app("wild", "*.example.com", &[], &[EMAIL]));
    });
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(
        err.contains("using the existing wildcard Access application id-wild"),
        "{err}"
    );
}

#[test]
fn counts_an_application_in_both_lists_once() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        let wild = app("wild", "*.example.com", &["idp-1"], &[EMAIL]);
        cf.account_apps.push(wild.clone());
        cf.zone_apps.push(wild);
    });
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(
        err.contains("using the existing wildcard Access application id-wild"),
        "{err}"
    );
    assert!(!err.contains("keep one"), "{err}");
}

#[test]
fn keeps_secrets_and_emails_out_of_the_output() {
    let fx = Fixture::new();
    fx.server.with(|cf| {
        cf.probe = (
            302,
            Some("https://example.com/?sig=location-s3cret".to_owned()),
        );
    });
    let output = fx.access(&["--yes"]).arg("-vv").output().unwrap();
    assert!(!output.status.success());
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr(&output)
    );
    assert!(
        all.contains("m***@example.com") && all.contains("DEBUG"),
        "{all}"
    );
    for secret in [EMAIL, TOKEN, IDP_SECRET, "location-s3cret"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[test]
fn masks_emails_in_login_method_names() {
    let fx = Fixture::new();
    fx.server.with(|cf| cf.provider_name = EMAIL);
    let err = succeeds(fx.access(&["--check"]).arg("-vv"));
    assert!(err.contains("through m***@example.com"), "{err}");
    let err = fails(&mut fx.access(&["--check", "--login", "you@example.org"]));
    assert!(
        err.contains("`--login y***@example.org` matches no"),
        "{err}"
    );
    assert!(
        !err.contains(EMAIL) && !err.contains("you@example.org"),
        "{err}"
    );
}

#[test]
fn names_a_login_method_without_a_name_by_its_type() {
    let fx = Fixture::new();
    fx.server.with(|cf| cf.provider_name = " ");
    let err = succeeds(&mut fx.access(&["--check"]));
    assert!(err.contains("@example.com through google\n"), "{err}");
}

// ------------------------------------------------------------- --group

const STATE_TOKEN: &str = "state-token-s3cret";
const AGENT_KEY: &str = "agent-key-s3cret";

/// The route labels with the group `sso`.
fn group_labels() -> Value {
    json!({
        "dockflare.access.groups": "sso",
        "dockflare.access.policy": "",
        "dockflare.access.custom_rules": "",
        "dockflare.access.allowed_idps": "",
    })
}

/// Dockflare's state, with the group `sso` allowing `emails`, the route's
/// `rule` if any, and secrets that holo must never show.
fn dockflare_state(emails: &[&str], rule: Option<Value>) -> String {
    let include: Vec<Value> = emails
        .iter()
        .map(|e| json!({"email": {"email": e}}))
        .collect();
    let mut rules = json!({"wiki.example.com|": {"access_policy_type": "custom"}});
    if let Some(rule) = rule {
        rules[format!("{HOST}|")] = rule;
    }
    json!({
        "state_schema_version": 3,
        "agent_cf_token": STATE_TOKEN,
        "agents": {"a1": {"api_key": AGENT_KEY}},
        "access_groups": {
            "sso": {
                "id": "sso",
                "display_name": "SSO",
                "allowed_idps": [],
                "policies": [
                    {"name": "Allow defined users", "decision": "allow", "include": include},
                    {"name": "Default Deny", "decision": "deny", "include": [{"everyone": {}}]}
                ]
            }
        },
        "managed_rules": rules
    })
    .to_string()
}

/// The rule Dockflare records once it applied the group to its app.
fn applied() -> Value {
    json!({
        "access_policy_type": "group",
        "access_group_id": ["sso"],
        "access_app_id": format!("id-DockFlare-{HOST}"),
        "access_policy_ui_override": false
    })
}

/// A fixture for `--group sso`: the resolved group labels, the group in
/// Dockflare's state, and the rule Dockflare records on deployment. Its
/// application offers every login method and ends with a deny.
fn group_fixture() -> Fixture {
    let fx = Fixture::new();
    fx.resolve(&json!({"labels": group_labels()}));
    fx.write(
        "appdata/dockflare/state.json",
        &dockflare_state(&[EMAIL], None),
    );
    fx.write(
        "state-later.json",
        &dockflare_state(&[EMAIL], Some(applied())),
    );
    fx.server.with(|cf| {
        let mut dockflare = app(&format!("DockFlare-{HOST}"), HOST, &[], &[EMAIL]);
        dockflare["policies"][0]["precedence"] = json!(1);
        dockflare["policies"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "Default Deny", "decision": "deny", "include": [{"everyone": {}}], "precedence": 2}));
        cf.dockflare_app = Some(dockflare);
    });
    fx
}

#[test]
fn sets_up_the_route_with_a_group_then_checks() {
    let fx = group_fixture();
    let err = succeeds(&mut fx.access(&["--group", "sso", "--yes"]));
    assert!(
        err.contains("Dockflare group `sso`")
            && err.contains("verified: dockflare.example.com asks for the Cloudflare Access login"),
        "{err}"
    );
    assert_eq!(
        fx.local().unwrap(),
        "services:\n  \"dockflare\":\n    labels:\n      \"dockflare.enable\": \"true\"\n      \
         \"dockflare.access.groups\": \"sso\"\n      \"dockflare.access.policy\": \"\"\n      \
         \"dockflare.access.custom_rules\": \"\"\n      \"dockflare.access.allowed_idps\": \"\"\n"
    );
    let posts = fx.server.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["allowed_idps"], json!(["idp-1"]));
    assert!(!fx.docker_log().contains("stop"));

    let err = succeeds(&mut fx.access(&["--group", "sso", "--check"]));
    assert!(err.contains("verified: dockflare.example.com"), "{err}");
}

#[test]
fn checks_a_custom_route_against_a_group_without_waiting() {
    let fx = Fixture::new();
    first_run(&fx);
    fx.write(
        "appdata/dockflare/state.json",
        &dockflare_state(&[EMAIL], None),
    );
    let err = succeeds(&mut fx.access(&["--group", "sso", "--check"]));
    assert!(
        err.contains("plan: set the route's labels")
            && err.contains("not verified: the route does not use these Access labels yet"),
        "{err}"
    );
}

#[test]
fn refuses_dockflare_outside_the_infra_stack_before_any_request() {
    let fx = Fixture::new();
    fx.holo().args(["stack", "rm", "infra"]).assert().success();
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("stack"))
        .args(["--name", "base"])
        .assert()
        .success();
    let err = fails(&mut fx.access(&["--yes"]));
    assert!(
        err.contains("base/dockflare from the dockflare template runs only in the infra stack"),
        "{err}"
    );
    assert_eq!(fx.server.requests().len(), 0);
    assert_eq!(fx.local(), None);
}

#[test]
fn refuses_a_group_option_before_any_request() {
    let fx = group_fixture();
    for (extra, part) in [
        (
            &["--group", "sso", "--login", "google"][..],
            "cannot be used with",
        ),
        (
            &["--group", "public-default-bypass"][..],
            "Dockflare's own groups",
        ),
        (&["--group", "SSO"][..], "lowercase letters"),
    ] {
        let err = fails(&mut fx.access(extra));
        assert!(err.contains(part), "{extra:?}: {err}");
    }
    assert_eq!(fx.server.requests().len(), 0);
}

#[test]
fn refuses_a_group_that_dockflare_cannot_apply_safely() {
    let other = json!({"access_policy_type": "custom", "access_app_id": "id-wiki"});
    let overridden = json!({"access_policy_ui_override": true});
    let mut bypass: Value = serde_json::from_str(&dockflare_state(&[EMAIL], None)).unwrap();
    bypass["access_groups"]["sso"]["policies"][0]["decision"] = json!("bypass");
    let cases = [
        (None, "finish Dockflare's setup wizard"),
        (
            Some(dockflare_state(&[EMAIL], None).replace("\"sso\":", "\"home\":")),
            "no access group `sso`",
        ),
        (Some(bypass.to_string()), "decision `bypass`"),
        (
            Some(dockflare_state(&[EMAIL, "you@example.com"], None)),
            "other people",
        ),
        (
            Some(dockflare_state(&[EMAIL], Some(overridden))),
            "set in Dockflare's UI",
        ),
        (
            Some(dockflare_state(&[EMAIL], Some(other))),
            "names the Access application id-wiki",
        ),
    ];
    for (state, part) in cases {
        let fx = group_fixture();
        fx.server.with(|cf| {
            cf.account_apps
                .push(app("wiki", "wiki.example.com", &["idp-1"], &[EMAIL]));
        });
        let file = fx.path("appdata/dockflare/state.json");
        match state {
            Some(state) => fs::write(&file, state).unwrap(),
            None => fs::remove_file(&file).unwrap(),
        }
        let err = fails(&mut fx.access(&["--group", "sso", "--yes"]));
        assert!(err.contains(part), "{part}: {err}");
        assert!(!err.contains("you@example.com"), "{err}");
        assert_eq!(fx.server.posts().len(), 0, "{part}");
        assert!(!fx.docker_log().contains(" up -d"), "{part}");
        assert_eq!(fx.local(), None, "{part}");
    }
}

#[test]
fn refuses_a_state_file_holo_did_not_read() {
    let fx = group_fixture();
    fx.resolve(
        &json!({"labels": group_labels(), "environment": {"STATE_FILE_PATH": "/app/data/x.json"}}),
    );
    let err = fails(&mut fx.access(&["--group", "sso", "--yes"]));
    assert!(
        err.contains("STATE_FILE_PATH") && err.contains("started nothing"),
        "{err}"
    );
    assert!(!fx.docker_log().contains(" up -d"));
}

#[test]
fn stops_the_ui_when_the_group_changes_during_the_run() {
    let fx = group_fixture();
    fx.write(
        "state-later.json",
        &dockflare_state(&[EMAIL, "you@example.com"], Some(applied())),
    );
    let err = fails(&mut fx.access(&["--group", "sso", "--yes"]));
    assert!(
        err.contains("group `sso` changed during the run") && err.contains("holo stopped the UI"),
        "{err}"
    );
    assert!(!err.contains("you@example.com"), "{err}");
}

#[test]
fn keeps_dockflares_secrets_out_of_the_output() {
    let fx = group_fixture();
    let output = fx
        .access(&["--group", "sso", "--yes"])
        .arg("-vv")
        .output()
        .unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr(&output)
    );
    assert!(output.status.success(), "{all}");
    for secret in [EMAIL, TOKEN, STATE_TOKEN, AGENT_KEY, IDP_SECRET] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[test]
fn waits_until_dockflare_applied_the_group() {
    let fx = group_fixture();
    // Dockflare's application is there at once, but its rule still has the
    // custom policy until the second list.
    let custom =
        json!({"access_policy_type": "custom", "access_app_id": format!("id-DockFlare-{HOST}")});
    fx.write("state-later.json", &dockflare_state(&[EMAIL], Some(custom)));
    fx.write(
        "state-delayed.json",
        &dockflare_state(&[EMAIL], Some(applied())),
    );
    fx.server.with(|cf| cf.apply_on_list = Some(2));
    let err = succeeds(&mut fx.access(&["--group", "sso", "--yes"]));
    assert!(err.contains("verified: dockflare.example.com"), "{err}");
    fx.server.with(|cf| assert_eq!(cf.lists_after_deploy, 2));
}
