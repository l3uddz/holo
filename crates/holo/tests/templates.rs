//! End-to-end tests of templates from repositories, against a local server in
//! place of GitHub and a fake `docker` that reads only what the tests need
//! from a Compose file.
//!
//! Only debug builds read `HOLO_GITHUB_API`, so these tests would reach the
//! real GitHub in a release build and are compiled only in debug builds.
#![cfg(all(unix, debug_assertions))]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

mod common;

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use common::Sandbox;
use common::github::{Github, Reply, Sums, hex};
use predicates::prelude::*;

const TEMPLATE_REPOS: &str = "example/first,example/second";
const TEMPLATE_REPO_FIRST: &str = "example/first";
const TEMPLATE_REPO_SECOND: &str = "example/second";
const TEMPLATE_COMPOSE: &[u8] = b"services: {}\n";
const TEMPLATE_TOML: &[u8] = b"description = 'Example app'\n";

/// The end of the prompt for a secret, the last text before holo turns off
/// the echo of the terminal.
const SECRET: &str = "[Enter to skip] >";

/// The only repository in the default list.
const DEFAULT_REPO: &str = "l3uddz/holo-templates";

/// A fake `docker` that records each call. For `compose -f <file> config` it
/// prints the services of that file as JSON: their names, which start at
/// two spaces, with the fields from their `# json:` comments. A `# refuse`
/// comment makes it fail as Compose does for a wrong file.
const DOCKER: &str = r#"#!/bin/sh
echo "$@" >> "$DOCKER_LOG"
if [ -n "${DOCKER_ENV:-}" ]; then
  env | grep -E '^(HOLO_|TUNNEL_TOKEN=)' | sort >> "$DOCKER_ENV"
fi
file=
while [ $# -gt 0 ]; do
  [ "$1" = -f ] && file=$2
  shift
done
[ -n "$file" ] || exit 0
[ "$(ls -A "$(dirname "$file")")" = compose.yml ] || { echo "not alone" >&2; exit 1; }
if grep -q '# refuse' "$file"; then
  echo "validating $file: services.web additional properties 'picture' not allowed" >&2
  exit 1
fi
awk '
  BEGIN { printf "{\"services\":{"; top = "" }
  /^# top-json: / { sub(/^# top-json: /, ""); top = top "," $0; next }
  /^[^ #]/ { inside = /^services:/ }
  inside && /^  [^ #].*:$/ {
    gsub(/[ :"]/, "")
    printf "%s\"%s\":{", services++ ? "}," : "", $0
    fields = 0
  }
  /^    # json: / { sub(/^    # json: /, ""); printf "%s%s", fields++ ? "," : "", $0 }
  END { printf "%s}%s}", services ? "}" : "", top }
' "$file"
"#;

fn bin() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| common::bin_dir("holo-templates-bins", &[("docker", DOCKER)]))
}

struct Fixture {
    sandbox: Sandbox,
    github: Github,
}

impl Fixture {
    /// A host with the registered stack `media`.
    fn new() -> Self {
        let fx = Self::empty();
        fx.ok(&["stack", "new", "media"]);
        fx
    }

    fn empty() -> Self {
        Self {
            sandbox: Sandbox::new(),
            github: Github::new(),
        }
    }

    fn std_holo(&self) -> std::process::Command {
        let mut cmd = self.sandbox.std_command(
            assert_cmd::cargo::cargo_bin!("holo"),
            &[bin()],
            "conf/config.toml",
            "data",
        );
        cmd.env("HOLO_GITHUB_API", self.github.api.base())
            .env("HOLO_STACKS_DIR", self.path("stacks"))
            .env("DOCKER_LOG", self.docker_log())
            .env("DOCKER_ENV", self.path("docker.env"));
        cmd
    }

    fn holo(&self) -> Command {
        Command::from_std(self.std_holo())
    }

    /// Runs holo, which must succeed, and returns its stderr.
    fn ok(&self, args: &[&str]) -> String {
        let assert = self.holo().args(args).assert().success();
        String::from_utf8(assert.get_output().stderr.clone()).unwrap()
    }

    /// Runs holo, which must exit with 1, and returns its stderr.
    fn fails(&self, args: &[&str]) -> String {
        let assert = self.holo().args(args).assert().code(1);
        String::from_utf8(assert.get_output().stderr.clone()).unwrap()
    }

    /// Runs holo in a terminal. Each step waits for a text in the output and
    /// then types an answer. Returns whether holo succeeded, and the output.
    fn in_terminal(&self, args: &[&str], steps: &[(&str, &str)]) -> (bool, String) {
        let holo = self.std_holo();
        let transcript = self.path("terminal.log");
        let output = fs::File::create(&transcript).unwrap();
        let mut command = "tty > \"$HOLO_TEST_TTY\"; exec \"$HOLO_TEST_EXE\"".to_owned();
        for arg in args {
            assert!(!arg.contains('\''), "{arg}");
            write!(command, " '{arg}'").unwrap();
        }
        let mut child = std::process::Command::new("script")
            .args(["--quiet", "--return", "--command", &command, "/dev/null"])
            .env_clear()
            .envs(holo.get_envs().map(|(key, value)| (key, value.unwrap())))
            .env("HOLO_TEST_EXE", holo.get_program())
            .env("HOLO_TEST_TTY", self.path("tty"))
            .stdin(Stdio::piped())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut keys = child.stdin.take().unwrap();
        let mut seen = 0;
        for (prompt, answer) in steps {
            seen = self.wait_for(prompt, seen, deadline);
            std::io::Write::write_all(&mut keys, answer.as_bytes()).unwrap();
        }
        let mut timed_out = false;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                child.kill().unwrap();
                timed_out = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        drop(keys);
        let text = String::from_utf8_lossy(&fs::read(&transcript).unwrap()).replace('\r', "");
        assert!(!timed_out, "holo did not end: {text}");
        (status.success(), text)
    }

    /// Waits until the output of [`Self::in_terminal`] has `prompt` after
    /// the byte `seen`, and for a secret, until the terminal hides what is
    /// typed. Returns where the prompt ends.
    fn wait_for(&self, prompt: &str, seen: usize, deadline: Instant) -> usize {
        loop {
            let bytes = fs::read(self.path("terminal.log")).unwrap();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if let Some(index) = text[seen..].find(prompt)
                && (prompt != SECRET || !self.echoes())
            {
                return seen + index + prompt.len();
            }
            assert!(Instant::now() < deadline, "no {prompt:?} in {text}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Whether the terminal of [`Self::in_terminal`] shows what is typed.
    fn echoes(&self) -> bool {
        let output = std::process::Command::new("stty")
            .args(["-a", "-F", self.sandbox.read("tty").trim()])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let settings = String::from_utf8(output.stdout).unwrap();
        settings.split_whitespace().any(|setting| setting == "echo")
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.sandbox.path(relative)
    }

    fn docker_log(&self) -> PathBuf {
        self.path("docker.log")
    }

    /// Publishes release `tag` of the default repository with one template.
    fn publish(&self, tag: &str, template: &str, compose: &str, manifest: &str) {
        self.publish_to(DEFAULT_REPO, tag, template, compose, manifest);
    }

    fn publish_to(&self, repo: &str, tag: &str, template: &str, compose: &str, manifest: &str) {
        self.github.publish_templates(
            repo,
            tag,
            &[
                (&format!("{template}/compose.yml"), compose.as_bytes()),
                (&format!("{template}/template.toml"), manifest.as_bytes()),
            ],
            Sums::Good,
        );
    }

    /// The `compose.yml` of a service, as `<stack>/<name>`.
    fn compose(&self, service: &str) -> String {
        self.sandbox.read(&format!("stacks/{service}/compose.yml"))
    }

    fn assert_not_created(&self, service: &str) {
        let dir = self.path("stacks").join(service);
        assert!(!dir.exists(), "{} exists", dir.display());
        assert!(
            !self.path("conf/env.toml").exists(),
            "holo stored a variable"
        );
    }
}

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
            "/assets/example/first/SHA256SUMS",
            "/assets/example/first/holo-templates.tar.gz",
            "/repos/example/second/releases/latest",
            "/assets/example/second/SHA256SUMS",
            "/assets/example/second/holo-templates.tar.gz",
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
        rows[1]["questions"],
        serde_json::json!([
            {
                "name": "http3",
                "ask": "Enable HTTP/3 (QUIC over UDP 443)?",
                "type": "yes-no",
                "default": false
            }
        ])
    );
    assert_eq!(rows[2]["questions"], serde_json::json!([]));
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

// ---------------------------------------------------------------- new services

/// A template with every type of question. The `# json:` comments are what
/// the fake `docker` shows as the fields of a service.
const PLEX: &str = r#"# Plex Media Server: open http://127.0.0.1:32400/web.
services:
  [[ name ]]:
    image: "plexinc/pms-docker:[[ image ]]"
    # json: "user": "1000"
[% if expose == "lan" %]
    ports: ["32400:32400"]
    # json: "ports": ["32400:32400"]
[% else %]
    labels:
      caddy: "[[ hostname ]]"
[% endif %]
    volumes:
      - "${MEDIA_DIR:?run holo env set MEDIA_DIR}:/media"
    read_only: [[ media_read_only ]]
"#;

const PLEX_TOML: &str = r#"
description = "Plex Media Server"

[[questions]]
name = "image"
ask = "Which version of Plex?"
type = "choice"
choices = [{ value = "latest" }, { value = "plexpass", label = "Plex Pass" }]
default = "latest"

[[questions]]
name = "expose"
ask = "How do you want to reach Plex?"
type = "choice"
choices = [{ value = "lan", label = "On my LAN" }, { value = "caddy" }]

[[questions]]
name = "hostname"
ask = "Which hostname?"
type = "text"
default = "[[ name ]].${HOLO_PUBLIC_DOMAIN}"
when = { expose = "caddy" }

[[questions]]
name = "media_read_only"
ask = "Mount your media read-only?"
type = "yes-no"
default = true

[[questions]]
name = "MEDIA_DIR"
ask = "Which folder holds your media?"
type = "variable"

[[questions]]
name = "PLEX_CLAIM"
ask = "Which claim token?"
type = "variable"
secret = true
"#;

const NOTES: &str = "services:\n  [[ name ]]:\n    image: notes\n    # json: \"user\": \"1\"\n  [[ name ]]-db:\n    image: postgres\n    # json: \"user\": \"1\"\n";
const NOTES_TOML: &str = "description = 'Notes'\n";

const NEW_PLEX: [&str; 5] = ["docker", "new", "media/plex", "--template", "plex"];

fn with<'a>(args: &[&'a str], more: &[&'a str]) -> Vec<&'a str> {
    [args, more].concat()
}

fn answers(contents: &str) -> &str {
    contents.lines().nth(2).unwrap()
}

fn assert_has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "missing {part:?}: {text}");
    }
}

fn assert_lacks(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(!text.contains(part), "has {part:?}: {text}");
    }
}

/// Whether the checksum in the header matches the rest of the file.
fn is_unedited(contents: &str) -> bool {
    let (header, body) = contents.split_once('\n').unwrap();
    header.ends_with(&format!(" sha256={}", hex(body.as_bytes())))
}

#[test]
fn a_script_creates_a_service_from_a_repository_template() {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    let stderr = fx.ok(&with(&NEW_PLEX, &["--set", "expose=lan"]));
    let compose = fx.compose("media/plex");
    let mut lines = compose.lines();
    assert!(lines.next().unwrap().starts_with(
        "# holo-template: repo=l3uddz/holo-templates template=plex version=1.4.0 service=plex \
         sha256="
    ));
    assert!(is_unedited(&compose));
    assert_has(
        lines.next().unwrap(),
        &["Managed by holo", "compose.local.yml"],
    );
    assert_eq!(
        compose.splitn(3, '\n').nth(2).unwrap(),
        r#"# holo-answers: {"image":"latest","expose":"lan","media_read_only":true}
# Plex Media Server: open http://127.0.0.1:32400/web.
services:
  plex:
    image: "plexinc/pms-docker:latest"
    # json: "user": "1000"
    ports: ["32400:32400"]
    # json: "ports": ["32400:32400"]
    volumes:
      - "${MEDIA_DIR:?run holo env set MEDIA_DIR}:/media"
    read_only: true
"#
    );
    assert_has(
        &stderr,
        &[
            "image: using latest",
            "media_read_only: using true",
            "run `holo env set MEDIA_DIR`",
            "from the template plex of l3uddz/holo-templates 1.4.0",
            "holo docker up media",
            "plex: publishes port 32400:32400",
            "the comments at the top of the file hold the next steps",
        ],
    );
    assert_lacks(&stderr, &["sets no user"]);
    assert!(!fx.path("stacks/media/plex/compose.local.yml").exists());
    let calls = fx.sandbox.read("docker.log");
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert_has(
        &calls,
        &["config --no-interpolate --no-path-resolution --format json\n"],
    );
}

#[test]
fn a_contained_service_from_a_template_has_no_access_note() {
    let fx = Fixture::new();
    fx.publish("v1.0.0", "notes", NOTES, NOTES_TOML);
    let stderr = fx.ok(&["docker", "new", "notes", "--template", "notes"]);
    assert_lacks(&stderr, &["access"]);
    assert_eq!(answers(&fx.compose("media/notes")), "# holo-answers: {}");
}

#[test]
fn a_terminal_asks_the_questions_and_stores_the_variables() {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    let (success, output) = fx.in_terminal(
        &NEW_PLEX,
        &[
            ("2. plexpass (Plex Pass)", "2\n"),
            ("1. lan (On my LAN)", "\n"),
            // It has no default, so holo asks again.
            ("1. lan (On my LAN)", "caddy\n"),
            ("[plex.${HOLO_PUBLIC_DOMAIN}] >", "a\"b\n"),
            ("cannot hold", ""),
            ("[plex.${HOLO_PUBLIC_DOMAIN}] >", "\n"),
            ("Mount your media read-only?", "n\n"),
            ("Which folder holds your media?", "/srv/media\n"),
            ("Which claim token?", ""),
            (SECRET, "claim-s3cret\n"),
        ],
    );
    assert!(success, "{output}");
    assert_has(&output, &["created "]);
    assert_lacks(&output, &["claim-s3cret"]);
    let compose = fx.compose("media/plex");
    assert_eq!(
        answers(&compose),
        r#"# holo-answers: {"image":"plexpass","expose":"caddy","hostname":"plex.${HOLO_PUBLIC_DOMAIN}","media_read_only":false}"#
    );
    assert_has(&compose, &["caddy: \"plex.${HOLO_PUBLIC_DOMAIN}\""]);
    assert_lacks(&compose, &["/srv/media", "ports:"]);
    for (name, value) in [
        ("MEDIA_DIR", "/srv/media\n"),
        ("PLEX_CLAIM", "claim-s3cret\n"),
    ] {
        fx.holo()
            .args(["env", "get", name])
            .assert()
            .success()
            .stdout(value);
    }

    // Both variables are set now, so holo asks for neither.
    let (success, output) = fx.in_terminal(
        &[
            "docker",
            "new",
            "media/plex-kids",
            "--template",
            "plex",
            "--set",
            "expose=lan",
        ],
        &[("Which version of Plex?", "\n"), ("read-only?", "\n")],
    );
    assert!(success, "{output}");
    assert_lacks(&output, &["How do you want", "Which folder", "Which claim"]);
    assert!(fx.compose("media/plex-kids").contains("\n  plex-kids:\n"));
}

#[test]
fn ending_the_input_or_interrupting_creates_and_stores_nothing() {
    for key in ["\x04", "\x03"] {
        let fx = Fixture::new();
        fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
        let (success, output) = fx.in_terminal(
            &with(&NEW_PLEX, &["--set", "expose=lan"]),
            &[
                ("Which version of Plex?", "\n"),
                ("Mount your media read-only?", "\n"),
                ("Which folder holds your media?", "/srv/media\n"),
                ("Which claim token?", ""),
                (SECRET, key),
            ],
        );
        assert!(!success, "{output}");
        fx.assert_not_created("media/plex");
    }
}

#[test]
fn a_variable_in_the_environment_or_the_stack_is_not_asked() {
    let manifest = "description = 'Notes'\n\n[[questions]]\nname = 'MEDIA_DIR'\nask = 'Folder?'\ntype = 'variable'\n";
    let args = ["docker", "new", "media/notes", "--template", "notes"];
    let fx = Fixture::new();
    fx.publish("v1.4.0", "notes", NOTES, manifest);
    fx.holo()
        .args(args)
        .env("MEDIA_DIR", "/srv")
        .assert()
        .success()
        .stderr(predicate::str::contains("MEDIA_DIR").not());
    fx.sandbox.write("stacks/media/.env", "MEDIA_DIR=/srv\n");
    let stderr = fx.ok(&["docker", "new", "media/more", "--template", "notes"]);
    assert_lacks(&stderr, &["MEDIA_DIR"]);
    // Compose prefers the environment to `.env`, also when it is empty.
    fx.holo()
        .args(["docker", "new", "media/many", "--template", "notes"])
        .env("MEDIA_DIR", "")
        .assert()
        .success()
        .stderr(predicate::str::contains("holo env set MEDIA_DIR"));
    fx.sandbox.write("stacks/media/.env", "MEDIA_DIR=\n");
    let stderr = fx.ok(&["docker", "new", "media/most", "--template", "notes"]);
    assert_has(&stderr, &["holo env set MEDIA_DIR"]);
}

#[test]
fn a_rejected_answer_creates_nothing_and_is_not_repeated() {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    for (set, expected) in [
        (vec![], "--set expose=<answer> (lan, caddy)"),
        (vec!["expose=s3cret"], "choose one of lan, caddy"),
        (
            vec!["s3cret"],
            "image, expose, hostname, media_read_only, MEDIA_DIR",
        ),
        (
            vec!["colour=s3cret"],
            "image, expose, hostname, media_read_only, MEDIA_DIR",
        ),
        (vec!["PLEX_CLAIM=s3cret"], "holo env set PLEX_CLAIM"),
        (vec!["expose=lan", "expose=caddy"], "more than once"),
        (vec!["expose=lan", "hostname=s3cret"], "condition is false"),
    ] {
        let mut args = with(&NEW_PLEX, &["-vv"]);
        for answer in &set {
            args.extend(["--set", answer]);
        }
        let stderr = fx.fails(&args);
        assert!(stderr.contains(expected), "{set:?}: {stderr}");
        assert!(!stderr.contains("s3cret"), "{set:?}: {stderr}");
        fx.assert_not_created("media/plex");
    }
}

#[test]
fn an_answer_after_a_space_is_not_repeated() {
    let fx = with_plex();
    for command in [&NEW_PLEX[..], &CONFIGURE[..]] {
        for set in [
            &["--set", "hostname", "s3cret"][..],
            &["--set=hostname", "s3cret"],
            &["--set", "hostname", "--help=s3cret"],
        ] {
            fx.holo()
                .args(command)
                .args(set)
                .arg("-vv")
                .assert()
                .code(2)
                .stderr(predicate::str::contains("--set <question>=<answer>"))
                .stderr(predicate::str::contains("s3cret").not());
        }
    }
}

#[test]
fn set_needs_a_template_with_questions() {
    let fx = Fixture::new();
    let stderr = fx.fails(&[
        "docker",
        "new",
        "dockflare",
        "--template",
        "dockflare",
        "--set",
        "s3cret",
    ]);
    assert_has(&stderr, &["has no questions"]);
    assert_lacks(&stderr, &["s3cret"]);
    assert!(!fx.path("stacks/infra").exists());

    // Invalid --set on built-in caddy fails before creating or registering infra.
    let stderr = fx.fails(&[
        "docker",
        "new",
        "caddy",
        "--template",
        "caddy",
        "--set",
        "http3=maybe",
    ]);
    assert_has(&stderr, &["invalid --set answer for `http3`"]);
    assert_lacks(&stderr, &["maybe"]);
    assert!(!fx.path("stacks/infra").exists());
    fx.holo()
        .args(["stack", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("infra").not());

    fx.holo()
        .args([
            "docker", "new", "web", "--image", "nginx", "--set", "s3cret",
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--set").and(predicate::str::contains("--image")))
        .stderr(predicate::str::contains("s3cret").not());
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);
}

#[test]
fn local_mistakes_send_no_request() {
    let fx = Fixture::new();
    fx.ok(&["stack", "new", "infra"]);
    fx.sandbox
        .write("stacks/media/web/compose.yml", "services: {}\n");
    for (target, template, expected) in [
        (
            "media/plex",
            "../plex",
            "<template> or <owner>/<repo>/<template>",
        ),
        ("infra/plex", "plex", "needs a stack for apps"),
        ("nosuch/plex", "plex", "nosuch"),
        ("media/Plex", "plex", "lowercase DNS label"),
        ("media/web", "plex", "already exists"),
        (
            "media/plex",
            "example/templates/plex",
            "holo config set template_repos l3uddz/holo-templates,example/templates",
        ),
    ] {
        let stderr = fx.fails(&["docker", "new", target, "--template", template]);
        assert!(stderr.contains(expected), "{target} {template}: {stderr}");
    }
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);
    assert!(!fx.docker_log().exists());
}

#[test]
fn only_infra_registered_gives_no_hint_to_use_it() {
    let fx = Fixture::empty();
    fx.ok(&["stack", "new", "infra"]);
    let stderr = fx.fails(&["docker", "new", "plex", "--template", "plex"]);
    assert_has(&stderr, &["holo stack new <name>"]);
    assert_lacks(&stderr, &["infra/plex"]);
    let stderr = fx.fails(&["docker", "new", "plex", "--image", "plex"]);
    assert_has(&stderr, &["holo docker new infra/plex"]);
}

#[test]
fn the_first_listed_repository_wins_and_a_failure_stops_the_search() {
    let fx = Fixture::new();
    for (repo, image) in [(TEMPLATE_REPO_FIRST, "one"), (TEMPLATE_REPO_SECOND, "two")] {
        let compose = format!("services:\n  [[ name ]]:\n    image: {image}\n");
        fx.publish_to(repo, "v1.0.0", "notes", &compose, NOTES_TOML);
    }
    let new = |target: &str, template: &str| {
        let mut cmd = fx.holo();
        cmd.env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPOS).args([
            "docker",
            "new",
            target,
            "--template",
            template,
        ]);
        cmd.assert()
    };
    new("media/aa", "notes").success();
    assert!(fx.compose("media/aa").contains("image: one"));
    let before = fx.github.api.paths().len();
    new("media/bb", "Example/Second/notes").success();
    assert!(fx.compose("media/bb").contains("image: two"));
    assert!(fx.compose("media/bb").contains("repo=example/second "));
    assert!(
        fx.github.api.paths()[before..]
            .iter()
            .all(|path| !path.contains(TEMPLATE_REPO_FIRST))
    );

    new("media/cc", "nosuch").code(1).stderr(
        predicate::str::contains("no template is called `nosuch`")
            .and(predicate::str::contains("holo docker templates")),
    );
    fx.github.latest(TEMPLATE_REPO_FIRST, Reply::status(404));
    new("media/cc", "notes")
        .code(1)
        .stderr(predicate::str::contains(TEMPLATE_REPO_FIRST));
    assert!(!fx.path("stacks/media/cc").exists());
}

#[test]
fn a_template_that_breaks_a_rule_creates_nothing() {
    let service = "services:\n  [[ name ]]:\n    image: x\n";
    let cases = [
        // Compose refuses it, with the folder left out of its message.
        (
            format!("{service}# refuse\n"),
            NOTES_TOML,
            "validating compose.yml: services.web additional properties 'picture' not allowed",
        ),
        (
            "services:\n  database:\n    image: x\n".to_owned(),
            NOTES_TOML,
            "`database`",
        ),
        (
            format!("{service}  [[ name ]]_db:\n    image: x\n"),
            NOTES_TOML,
            "`notes_db`",
        ),
        (
            format!("{service}    labels:\n      holo.ingress.controller: \"direct\"\n"),
            NOTES_TOML,
            "only built-in templates can be ingress controllers",
        ),
        (
            format!("{service}    hostname: [[ nosuch ]]\n"),
            NOTES_TOML,
            "line 4",
        ),
        (
            service.to_owned(),
            "description = 'Notes'\nplatforms = ['x']\n",
            "platforms",
        ),
    ];
    for (compose, manifest, expected) in cases {
        let fx = Fixture::new();
        fx.publish("v1.0.0", "notes", &compose, manifest);
        let stderr = fx.fails(&["docker", "new", "media/notes", "--template", "notes"]);
        for expected in [expected, "`notes`", DEFAULT_REPO] {
            assert!(stderr.contains(expected), "missing {expected:?}: {stderr}");
        }
        assert_lacks(&stderr, &["holo-template-"]);
        fx.assert_not_created("media/notes");
    }
}

#[test]
fn a_rendered_file_above_the_limit_is_refused() {
    let fx = Fixture::new();
    // 40 answers of 200 characters on each line.
    let line = format!("# {}\n", "[[ text ]]".repeat(40));
    let compose = format!(
        "services:\n  [[ name ]]:\n    image: x\n{}",
        line.repeat(140)
    );
    let manifest = "description = 'Notes'\n\n[[questions]]\nname = 'text'\nask = 'Text?'\ntype = 'text'\nexample = 'x'\n";
    fx.publish("v1.0.0", "notes", &compose, manifest);
    let answer = format!("text={}", "x".repeat(200));
    let stderr = fx.fails(&[
        "docker",
        "new",
        "media/notes",
        "--template",
        "notes",
        "--set",
        &answer,
    ]);
    assert_has(&stderr, &["larger than 1 MiB"]);
    fx.assert_not_created("media/notes");
}

/// Root can write to a folder with mode 555 and enter one with mode 000.
fn is_root() -> bool {
    rustix::process::geteuid().as_raw() == 0
}

#[test]
fn an_unwritable_env_file_stores_nothing_and_creates_no_service() {
    if is_root() {
        return;
    }
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    let dir = fx.path("conf");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let (success, output) = fx.in_terminal(
        &with(&NEW_PLEX, &["--set", "expose=lan"]),
        &[
            ("Which version of Plex?", "\n"),
            ("Mount your media read-only?", "\n"),
            ("Which folder holds your media?", "/srv/media\n"),
            ("Which claim token?", ""),
            (SECRET, "claim-s3cret\n"),
        ],
    );
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!success, "{output}");
    assert_has(&output, &["conf/.env.toml"]);
    assert_lacks(&output, &["claim-s3cret"]);
    fx.assert_not_created("media/plex");
}

#[test]
fn a_failed_service_write_keeps_the_variables_for_the_next_run() {
    if is_root() {
        return;
    }
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    let dir = fx.path("stacks/media");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let (success, output) = fx.in_terminal(
        &with(&NEW_PLEX, &LAN),
        &[
            ("Mount your media read-only?", "\n"),
            ("Which folder holds your media?", "/srv/media\n"),
            ("Which claim token?", ""),
            (SECRET, "claim-s3cret\n"),
        ],
    );
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!success, "{output}");
    assert_has(&output, &["stored MEDIA_DIR, PLEX_CLAIM"]);
    assert_lacks(&output, &["created ", "claim-s3cret"]);
    assert!(!fx.path("stacks/media/plex").exists());
    fx.holo()
        .args(["env", "get", "MEDIA_DIR"])
        .assert()
        .success()
        .stdout("/srv/media\n");

    let (success, output) = fx.in_terminal(&with(&NEW_PLEX, &LAN), &[("read-only?", "\n")]);
    assert!(success, "{output}");
    assert_lacks(&output, &["Which folder", "Which claim"]);
}

#[test]
fn a_missing_answer_is_named_before_the_answer_that_depends_on_it() {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    let stderr = fx.fails(&with(&NEW_PLEX, &["--set", "hostname=plex.example.com"]));
    assert_has(&stderr, &["--set expose=<answer> (lan, caddy)"]);
    fx.assert_not_created("media/plex");
}

#[test]
fn names_of_helper_services_are_unique_in_a_stack() {
    let fx = Fixture::new();
    fx.publish("v1.0.0", "notes", NOTES, NOTES_TOML);
    let new_notes = ["docker", "new", "media/notes", "--template", "notes"];
    fx.sandbox
        .write("stacks/media/notes-db/compose.yml", "services: {}\n");
    let stderr = fx.fails(&new_notes);
    assert!(
        stderr.contains("notes-db, which the stack media already uses"),
        "{stderr}"
    );
    assert!(!fx.path("stacks/media/notes").exists());
    fs::remove_dir_all(fx.path("stacks/media/notes-db")).unwrap();

    fx.ok(&new_notes);
    let image = ["docker", "new", "media/notes-db", "--image", "postgres:17"];
    let stderr = fx.fails(&image);
    assert!(
        stderr.contains("the notes service notes defines a Compose service of that name"),
        "{stderr}"
    );
    assert!(!fx.path("stacks/media/notes-db").exists());

    // Compose cannot read the file any more, so holo cannot know its names.
    let path = fx.path("stacks/media/notes/compose.yml");
    let broken = format!("{}# refuse\n", fs::read_to_string(&path).unwrap());
    fs::write(&path, broken).unwrap();
    let stderr = fx.ok(&["docker", "new", "media/web", "--image", "nginx:1.27"]);
    assert!(
        stderr.contains("did not check the Compose service names of `notes`"),
        "{stderr}"
    );
    assert!(fx.path("stacks/media/web/compose.yml").exists());
}

// ---------------------------------------------------------------- configure

const LAN: [&str; 4] = ["--set", "expose=lan", "--set", "image=plexpass"];

/// A host with `media/plex` from release 1.4.0, for the LAN.
fn with_plex() -> Fixture {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "plex", PLEX, PLEX_TOML);
    fx.ok(&with(&NEW_PLEX, &LAN));
    fs::remove_file(fx.docker_log()).unwrap();
    fx
}

const CONFIGURE: [&str; 3] = ["docker", "configure", "media/plex"];

#[test]
fn configure_offers_the_answers_of_the_file_and_rewrites_it() {
    let fx = with_plex();
    fx.sandbox
        .write("stacks/media/plex/compose.local.yml", "services: {}\n");
    let (success, output) = fx.in_terminal(
        &with(&CONFIGURE, &["--set", "expose=caddy"]),
        &[
            ("[plexpass] >", "\n"),
            ("[plex.${HOLO_PUBLIC_DOMAIN}] >", "plex.example.com\n"),
            ("[Y/n] >", "\n"),
            ("Which folder holds your media?", "/srv/media\n"),
            ("Which claim token?", "\n"),
        ],
    );
    assert!(success, "{output}");
    assert_has(
        &output,
        &["configured media/plex", "run `holo docker up media`"],
    );
    assert_lacks(&output, &["How do you want"]);
    let compose = fx.compose("media/plex");
    assert!(is_unedited(&compose));
    assert_eq!(
        answers(&compose),
        r#"# holo-answers: {"image":"plexpass","expose":"caddy","hostname":"plex.example.com","media_read_only":true}"#
    );
    assert_has(&compose, &["caddy: \"plex.example.com\""]);
    assert_eq!(
        fx.sandbox.read("stacks/media/plex/compose.local.yml"),
        "services: {}\n"
    );
    let calls = fx.sandbox.read("docker.log");
    assert_eq!(calls.lines().count(), 1, "{calls}");

    // Going back drops the answer to the question that no longer applies.
    fx.ok(&with(&CONFIGURE, &["--set", "expose=lan"]));
    assert_eq!(
        answers(&fx.compose("media/plex")),
        r#"# holo-answers: {"image":"plexpass","expose":"lan","media_read_only":true}"#
    );
}

#[test]
fn the_same_answers_change_no_file_but_store_a_variable() {
    let fx = with_plex();
    // A new release that does not change this template.
    fx.publish("v1.5.0", "plex", PLEX, PLEX_TOML);
    let before = fx.compose("media/plex");
    let (success, output) = fx.in_terminal(
        &CONFIGURE,
        &[
            ("[plexpass] >", "\n"),
            ("[lan] >", "\n"),
            ("[Y/n] >", "\n"),
            ("Which folder holds your media?", "/srv/media\n"),
            ("Which claim token?", "\n"),
        ],
    );
    assert!(success, "{output}");
    assert_has(&output, &["stored MEDIA_DIR", "nothing changed"]);
    assert_lacks(&output, &["holo docker up"]);
    assert_eq!(fx.compose("media/plex"), before);
    fx.holo()
        .args(["env", "get", "MEDIA_DIR"])
        .assert()
        .success()
        .stdout("/srv/media\n");
    let stderr = fx.ok(&CONFIGURE);
    assert_lacks(&stderr, &["holo env set MEDIA_DIR"]);
}

#[test]
fn a_stored_answer_that_is_gone_needs_a_new_one() {
    let fx = with_plex();
    let manifest = PLEX_TOML.replace(r#"value = "plexpass""#, r#"value = "public""#);
    fx.publish("v1.5.0", "plex", PLEX, &manifest);
    let before = fx.compose("media/plex");
    let stderr = fx.fails(&CONFIGURE);
    assert_has(
        &stderr,
        &[
            "the stored answer to `image` is no longer valid",
            "--set image=<answer> (latest, public)",
        ],
    );
    assert_eq!(fx.compose("media/plex"), before);
    fx.ok(&with(&CONFIGURE, &["--set", "image=public"]));
    assert_has(
        &fx.compose("media/plex"),
        &["version=1.5.0", "pms-docker:public"],
    );
}

#[test]
fn configure_refuses_a_service_whose_name_another_file_defines() {
    let fx = Fixture::new();
    let gpu = "description = 'Wiki'\n[[questions]]\nname = 'gpu'\nask = 'GPU?'\ntype = 'yes-no'\ndefault = false\n";
    let wiki = "services:\n  [[ name ]]:\n    image: wiki\n";
    fx.publish("v1.0.0", "wiki", wiki, gpu);
    for target in ["media/wiki", "media/wiki-db"] {
        fx.ok(&["docker", "new", target, "--template", "wiki"]);
    }
    // An update runs no docker command, so it does not see the clash.
    fx.github.publish_holo(&format!("v{VERSION}"));
    let helper = format!("{wiki}  [[ name ]]-db:\n    image: postgres\n");
    fx.publish("v2.0.0", "wiki", &helper, gpu);
    fx.ok(&["update"]);
    let before = fx.compose("media/wiki-db");
    let stderr = fx.fails(&["docker", "configure", "media/wiki-db", "--set", "gpu=true"]);
    assert_has(&stderr, &["service name wiki-db is taken"]);
    assert_eq!(fx.compose("media/wiki-db"), before);
}

#[test]
fn configure_refuses_a_renamed_service_whose_name_another_folder_has() {
    let fx = with_plex();
    fs::rename(
        fx.path("stacks/media/plex"),
        fx.path("stacks/media/plex-old"),
    )
    .unwrap();
    let configure = ["docker", "configure", "media/plex-old"];
    let again = with(&configure, &["--set", "image=latest"]);
    fx.sandbox.write(
        "stacks/media/plex/compose.yml",
        "services:\n  plex:\n    image: other\n",
    );
    let before = fx.compose("media/plex-old");
    let stderr = fx.fails(&again);
    assert_has(&stderr, &["service name plex is taken in the stack media"]);
    assert_eq!(fx.compose("media/plex-old"), before);
    fs::remove_dir_all(fx.path("stacks/media/plex")).unwrap();
    fx.ok(&again);
    assert_has(&fx.compose("media/plex-old"), &["pms-docker:latest"]);
}

#[test]
fn configure_with_force_restores_a_file_with_a_changed_header() {
    let fx = with_plex();
    let before = fx.compose("media/plex");
    let (header, body) = before.split_once('\n').unwrap();
    let (fields, _) = header.split_once("sha256=").unwrap();
    let changed = format!("{fields}sha256={}\n{body}", "0".repeat(64));
    fx.sandbox.write("stacks/media/plex/compose.yml", &changed);
    fx.ok(&with(&CONFIGURE, &["--force"]));
    assert_eq!(fx.compose("media/plex"), before);
    fx.ok(&CONFIGURE);
}

#[test]
fn services_that_holo_cannot_configure_stay_as_they_are() {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "notes", NOTES, NOTES_TOML);
    fx.ok(&["docker", "new", "media/notes", "--template", "notes"]);
    fx.ok(&["docker", "new", "media/web", "--image", "nginx:1.27"]);
    fx.ok(&["docker", "new", "autoheal", "--template", "autoheal"]);
    let requests = fx.github.api.paths().len();
    for id in ["media/web", "infra/autoheal"] {
        let stderr = fx.fails(&["docker", "configure", id]);
        assert_has(
            &stderr,
            &["no questions", &format!("holo docker override {id}")],
        );
    }
    fx.holo()
        .args(["docker", "configure", "media/notes"])
        .env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPO_FIRST)
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "holo config set template_repos example/first,l3uddz/holo-templates",
        ));
    assert_eq!(fx.github.api.paths().len(), requests);

    let before = fx.compose("media/notes");
    let configure = ["docker", "configure", "notes", "--force"];
    let stderr = fx.fails(&configure);
    assert_has(
        &stderr,
        &["no questions", "holo docker override media/notes"],
    );
    fx.publish("v1.3.0", "notes", NOTES, NOTES_TOML);
    assert_has(&fx.fails(&configure), &["1.4.0", "1.3.0", "older"]);
    assert_eq!(fx.compose("media/notes"), before);
}

#[test]
fn an_edited_file_needs_force_even_for_the_same_answers() {
    let fx = with_plex();
    let written = fx.compose("media/plex");
    let edited = written.replace("plex:\n", "plex:\n    hostname: mine\n");
    fx.sandbox.write("stacks/media/plex/compose.yml", &edited);
    let requests = fx.github.api.paths().len();
    let stderr = fx.fails(&CONFIGURE);
    assert_has(&stderr, &["compose.local.yml", "--force"]);
    assert_eq!(fx.compose("media/plex"), edited);
    assert_eq!(fx.github.api.paths().len(), requests);
    fx.ok(&with(&CONFIGURE, &["--force"]));
    assert_eq!(fx.compose("media/plex"), written);

    let damaged = written.replace("# holo-answers: {", "# holo-answers: ");
    fx.sandbox.write("stacks/media/plex/compose.yml", &damaged);
    let stderr = fx.ok(&with(&CONFIGURE, &["--force", "--set", "expose=lan"]));
    assert_has(&stderr, &["cannot read the old answers of media/plex"]);
    // The default of the template, and not the old answer.
    assert_has(&fx.compose("media/plex"), &["pms-docker:latest"]);
}

#[test]
fn configure_counts_only_the_helpers_of_other_services() {
    let compose =
        format!("{NOTES}[% if search %]\n  [[ name ]]-search:\n    image: search\n[% endif %]\n");
    let manifest = format!(
        "{NOTES_TOML}\n[[questions]]\nname = 'search'\nask = 'Search?'\ntype = 'yes-no'\ndefault = false\n"
    );
    let fx = Fixture::new();
    fx.publish("v1.0.0", "notes", &compose, &manifest);
    fx.ok(&["docker", "new", "media/notes", "--template", "notes"]);
    fx.ok(&[
        "docker",
        "new",
        "media/notes-search",
        "--image",
        "nginx:1.27",
    ]);
    let before = fx.compose("media/notes");
    let configure = ["docker", "configure", "media/notes", "--set", "search=yes"];
    let stderr = fx.fails(&configure);
    assert_has(
        &stderr,
        &["notes-search, which the stack media already uses"],
    );
    assert_eq!(fx.compose("media/notes"), before);
    fs::remove_dir_all(fx.path("stacks/media/notes-search")).unwrap();
    // `notes` and `notes-db` are its own names.
    fx.ok(&configure);
    assert_has(&fx.compose("media/notes"), &["  notes-search:\n"]);
}

// ---------------------------------------------------------------- check

impl Fixture {
    /// Writes a template below `folder`, for `holo docker templates check`.
    fn template(&self, name: &str, compose: &str, manifest: &str) {
        self.sandbox
            .write(&format!("folder/{name}/compose.yml"), compose);
        self.sandbox
            .write(&format!("folder/{name}/template.toml"), manifest);
    }

    fn check(&self) -> assert_cmd::assert::Assert {
        self.holo()
            .args(["docker", "templates", "check"])
            .arg(self.path("folder"))
            .assert()
            .stdout("")
    }
}

#[test]
fn check_tries_each_combination_of_a_folder_once() {
    let fx = Fixture::empty();
    fx.sandbox.write("folder/README.md", "Templates\n");
    fx.sandbox.write("folder/.github/ci.yml", "jobs: {}\n");
    fx.template("plex", PLEX, PLEX_TOML);
    fx.template("notes", NOTES, NOTES_TOML);
    fx.check()
        .success()
        .stderr("✓ template notes is valid\n✓ template plex is valid\n");
    // 2 images, 2 ways to reach it and 2 kinds of mount, and one for notes.
    assert_eq!(fx.sandbox.read("docker.log").lines().count(), 9);
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);
}

#[test]
fn check_names_the_answers_of_each_problem_once() {
    let fx = Fixture::empty();
    fx.template(
        "plex",
        &PLEX.replace("[[ hostname ]]", "[[ hostnme ]]"),
        PLEX_TOML,
    );
    let gpu = "[[questions]]\nname = 'gpu'\nask = 'GPU?'\ntype = 'yes-no'\n";
    fx.template(
        "video",
        "services:\n  [[ name ]]:\n    image: video\n[% if gpu %]\n    # refuse\n[% endif %]\n",
        &format!("description = 'Video'\n{gpu}"),
    );
    fx.template(
        "traefik",
        "services:\n  [[ name ]]:\n    labels: [holo.ingress.controller=direct]\n",
        NOTES_TOML,
    );
    fx.sandbox.write("folder/half/template.toml", NOTES_TOML);
    fx.template(
        "web",
        "services:\n  [[ name ]]:\n    image: web\n",
        NOTES_TOML,
    );
    let assert = fx.check().code(1);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines.len(), 5, "{stderr}");
    for (line, expected) in lines.iter().zip([
        &["✗", "\"half\"", "missing compose.yml"][..],
        &["✗", "\"plex\"", "image=latest, expose=caddy", "line 11"],
        &["✗", "\"traefik\"", "only built-in templates"],
        &["✗", "\"video\"", "with gpu=true: ", "'picture' not allowed"],
        &["✓ template web is valid"],
    ]) {
        assert_has(line, expected);
    }
}

#[test]
fn check_needs_a_template_and_stops_at_256_combinations() {
    let fx = Fixture::empty();
    fs::create_dir_all(fx.path("folder/.github")).unwrap();
    fx.check()
        .code(1)
        .stderr(predicate::str::contains("has no template"));

    let mut manifest = "description = 'Many'\n".to_owned();
    for index in 0..9 {
        write!(
            manifest,
            "[[questions]]\nname = 'q{index}'\nask = 'Q?'\ntype = 'yes-no'\n"
        )
        .unwrap();
    }
    // Only the answers after the first 256 give the wrong file.
    let compose =
        "services:\n  [[ name ]]:\n    image: many\n[% if not q0 %]\n    # refuse\n[% endif %]\n";
    fx.template("many", compose, &manifest);
    fx.check().success().stderr(predicate::str::contains(
        "more than 256 combinations of answers",
    ));
    // Every other answer gives the same file.
    assert_eq!(fx.sandbox.read("docker.log").lines().count(), 1);

    // The last of the first 256.
    let others: Vec<_> = (1..9).map(|index| format!("q{index}")).collect();
    let compose = compose.replace("not q0", &format!("not ({})", others.join(" or ")));
    fx.template("many", &compose, &manifest);
    fx.check()
        .code(1)
        .stderr(predicate::str::contains("with q0=true, q1=false"));
}

#[test]
fn check_fails_for_a_template_that_it_cannot_read() {
    if is_root() {
        return;
    }
    let fx = Fixture::empty();
    fx.template("notes", NOTES, NOTES_TOML);
    fx.template("plex", PLEX, PLEX_TOML);
    let dir = fx.path("folder/plex");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let assert = fx.check();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert.code(1).stderr(
        predicate::str::contains("template notes is valid")
            .and(predicate::str::contains("\"plex\": cannot read")),
    );
}

#[test]
fn check_refuses_a_link_and_a_name_that_is_not_text() {
    use std::os::unix::ffi::OsStrExt as _;

    let fx = Fixture::empty();
    fx.template("notes", NOTES, NOTES_TOML);
    let folder = fx.path("folder");
    std::os::unix::fs::symlink("notes", folder.join("linked")).unwrap();
    let odd = folder.join(std::ffi::OsStr::from_bytes(b"odd\xff"));
    fs::create_dir(&odd).unwrap();
    fs::write(odd.join("template.toml"), NOTES_TOML).unwrap();
    fx.check().code(1).stderr(
        predicate::str::contains("template notes is valid")
            .and(predicate::str::contains("\"linked\": it is a link"))
            .and(predicate::str::contains("a template name needs")),
    );
}

#[test]
fn check_fails_for_an_entry_that_it_cannot_read() {
    let fx = Fixture::empty();
    fx.template("notes", NOTES, NOTES_TOML);
    let folder = fx.path("folder");
    std::os::unix::fs::symlink("nothing", folder.join("dangling")).unwrap();
    fx.check().success().stderr("✓ template notes is valid\n");
    std::os::unix::fs::symlink("loop", folder.join("loop")).unwrap();
    fx.check().code(1).stderr(
        predicate::str::contains("cannot read").and(predicate::str::contains("folder/loop")),
    );
}

#[test]
fn check_counts_the_lines_that_holo_adds_to_the_size() {
    let fx = Fixture::empty();
    let name = "services:\n  [[ name ]]:\n    image: notes\n";
    // Below 1 MiB without the answers line, and above it with that line.
    let room = (1 << 20) - name.len() - 600;
    let compose = format!(
        "{name}# {}{}\n",
        "[[ text ]]".repeat(room / 200),
        "x".repeat(room % 200)
    );
    let text = "x".repeat(200);
    let manifest = format!(
        "description = 'Notes'\n[[questions]]\nname = 'text'\nask = 'Text?'\ntype = 'text'\ndefault = '{text}'\n"
    );
    fx.template("notes", &compose, &manifest);
    fx.check()
        .code(1)
        .stderr(predicate::str::contains("larger than 1 MiB"));
}

// ---------------------------------------------------------------- update

const VERSION: &str = env!("CARGO_PKG_VERSION");

impl Fixture {
    /// A host with `media/plex` from release 1.4.0, for the LAN, and an
    /// up-to-date holo.
    fn to_update() -> Self {
        let fx = with_plex();
        fx.github.publish_holo(&format!("v{VERSION}"));
        fx
    }

    /// Publishes release 1.5.0 of `plex` with a changed text.
    fn publish_change(&self, manifest: &str) {
        let compose = PLEX.replace("read_only:", "init: true\n    read_only:");
        self.publish("v1.5.0", "plex", &compose, manifest);
    }

    /// The last row of `holo update --check`, which must exit with `code`
    /// and change nothing, and its stderr.
    fn check_row(&self, code: i32) -> (String, String) {
        let before = self.compose("media/plex");
        let output = self
            .holo()
            .args(["update", "--check"])
            .assert()
            .code(code)
            .get_output()
            .clone();
        assert_eq!(self.compose("media/plex"), before);
        let stdout = String::from_utf8(output.stdout).unwrap();
        let row = stdout.lines().last().unwrap();
        (
            row.split_whitespace().collect::<Vec<_>>().join(" "),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    /// Runs `holo update` with `args`, which must fail and change nothing.
    fn update_keeps_the_file(&self, args: &[&str], code: i32) -> String {
        let before = self.compose("media/plex");
        let assert = self.holo().arg("update").args(args).assert().code(code);
        assert_eq!(self.compose("media/plex"), before);
        assert!(!self.docker_log().exists(), "holo ran docker");
        String::from_utf8(assert.get_output().stderr.clone()).unwrap()
    }

    /// The requests for the files of template releases.
    fn template_downloads(&self) -> usize {
        let paths = self.github.api.paths();
        paths
            .iter()
            .filter(|path| path.ends_with("/holo-templates.tar.gz"))
            .count()
    }
}

#[test]
fn update_rewrites_a_file_whose_template_changed() {
    let fx = Fixture::to_update();
    fx.sandbox
        .write("stacks/media/plex/compose.local.yml", "services: {}\n");
    fx.publish_change(PLEX_TOML);
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 -> 1.5.0");
    let stderr = fx.ok(&["update"]);
    assert_has(
        &stderr,
        &[
            "updated the plex template of media/plex from 1.4.0 to 1.5.0",
            "media/plex needs MEDIA_DIR: run `holo env set MEDIA_DIR`",
            "holo docker up media",
        ],
    );
    assert_lacks(&stderr, &["new questions"]);
    let compose = fx.compose("media/plex");
    assert!(is_unedited(&compose));
    assert_has(
        &compose,
        &["version=1.5.0", "init: true", "pms-docker:plexpass"],
    );
    assert_eq!(
        fx.sandbox.read("stacks/media/plex/compose.local.yml"),
        "services: {}\n"
    );
    assert!(!fx.docker_log().exists(), "holo ran docker");
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.5.0 up to date");
}

#[test]
fn update_leaves_a_file_whose_template_did_not_change() {
    let fx = Fixture::to_update();
    let downloads = fx.template_downloads();
    // The same release, an older one, then a newer one with the same text.
    for (tag, more) in [("v1.4.0", 0), ("v1.3.0", 0), ("v1.5.0", 1)] {
        fx.publish(tag, "plex", PLEX, PLEX_TOML);
        let stderr = fx.update_keeps_the_file(&[], 0);
        assert_has(&stderr, &["media/plex: plex 1.4.0 is up to date"]);
        assert_lacks(&stderr, &["holo docker up"]);
        assert_eq!(fx.template_downloads(), downloads + more, "{tag}");
    }
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 up to date");
    // An edited file counts as older only when the template changed.
    let edited = format!("{}# mine\n", fx.compose("media/plex"));
    fx.sandbox.write("stacks/media/plex/compose.yml", &edited);
    fx.update_keeps_the_file(&[], 0);
}

#[test]
fn an_edited_file_from_a_repository_needs_force() {
    let fx = Fixture::to_update();
    fx.publish_change(PLEX_TOML);
    let edited = format!("{}# mine\n", fx.compose("media/plex"));
    fx.sandbox.write("stacks/media/plex/compose.yml", &edited);
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 edited");
    let stderr = fx.update_keeps_the_file(&[], 1);
    assert_has(&stderr, &["changed by hand", "holo update --force"]);
    fx.ok(&["update", "--force"]);
    let compose = fx.compose("media/plex");
    assert!(is_unedited(&compose));
    assert_has(&compose, &["version=1.5.0", "pms-docker:plexpass"]);
    assert_lacks(&compose, &["# mine"]);
}

#[test]
fn damaged_answers_need_configure_also_with_force() {
    let fx = Fixture::to_update();
    let damaged = fx
        .compose("media/plex")
        .replace("# holo-answers: {", "# holo-answers: ");
    fx.sandbox.write("stacks/media/plex/compose.yml", &damaged);
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 up to date");
    fx.publish_change(PLEX_TOML);
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 edited");
    for args in [&[][..], &["--force"]] {
        let stderr = fx.update_keeps_the_file(args, 1);
        assert_has(&stderr, &["holo docker configure --force media/plex"]);
    }
}

#[test]
fn an_answer_that_is_not_text_is_damaged() {
    let fx = Fixture::to_update();
    fx.ok(&with(
        &CONFIGURE,
        &["--set", "expose=caddy", "--set", "hostname=yup"],
    ));
    fs::remove_file(fx.docker_log()).unwrap();
    let path = fx.path("stacks/media/plex/compose.yml");
    let mut damaged = fs::read(&path).unwrap();
    let index = damaged.windows(3).position(|text| text == b"yup").unwrap();
    damaged[index + 1] = 0xff;
    fs::write(&path, &damaged).unwrap();
    fx.publish_change(PLEX_TOML);
    let stderr = fx.fails(&["update", "--force"]);
    assert_has(&stderr, &["holo docker configure --force media/plex"]);
    assert_eq!(fs::read(&path).unwrap(), damaged);
}

#[test]
fn a_new_question_gets_its_default_and_a_note() {
    let fx = Fixture::to_update();
    let gpu = "\n[[questions]]\nname = 'gpu'\nask = 'GPU?'\ntype = 'yes-no'\n";
    fx.publish(
        "v1.5.0",
        "plex",
        PLEX,
        &format!("{PLEX_TOML}{gpu}default = false\n"),
    );
    // The Compose part stays the same, but the answers change.
    assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 -> 1.5.0");
    let stderr = fx.ok(&["update"]);
    assert_has(
        &stderr,
        &[
            "gpu: using its default, false",
            "holo docker configure media/plex",
        ],
    );
    assert_eq!(
        answers(&fx.compose("media/plex")),
        r#"# holo-answers: {"image":"plexpass","expose":"lan","media_read_only":true,"gpu":false}"#
    );
}

#[test]
fn an_update_that_needs_an_answer_never_guesses() {
    let gpu = "\n[[questions]]\nname = 'gpu'\nask = 'GPU?'\ntype = 'yes-no'\n";
    for (manifest, name) in [
        // A choice that is gone.
        (
            PLEX_TOML.replace(r#"value = "plexpass""#, r#"value = "public""#),
            "image",
        ),
        // A new question without a default.
        (format!("{PLEX_TOML}{gpu}"), "gpu"),
        // A renamed question, whose default could undo the choice.
        (
            PLEX_TOML.replace(r#"name = "image""#, r#"name = "edition""#),
            "edition",
        ),
    ] {
        let fx = Fixture::to_update();
        fx.publish_change(&manifest);
        assert_eq!(fx.check_row(0).0, "media/plex plex 1.4.0 needs answers");
        for args in [&[][..], &["--force"]] {
            let stderr = fx.update_keeps_the_file(args, 1);
            assert_has(
                &stderr,
                &[&format!("`{name}`"), "holo docker configure media/plex"],
            );
        }
    }
}

#[test]
fn answers_to_questions_that_are_gone_are_dropped() {
    let fx = Fixture::to_update();
    let manifest = "description = 'Plex'\n\n[[questions]]\nname = 'expose'\nask = 'How?'\ntype = 'choice'\nchoices = [{ value = 'lan' }, { value = 'caddy' }]\n";
    let compose = "services:\n  [[ name ]]:\n    image: [[ expose ]]\n";
    fx.publish("v1.5.0", "plex", compose, manifest);
    fx.ok(&["update"]);
    assert_eq!(
        answers(&fx.compose("media/plex")),
        r#"# holo-answers: {"expose":"lan"}"#
    );
}

#[test]
fn a_template_that_holo_cannot_use_leaves_the_file_with_a_warning() {
    let controller = format!("{PLEX}# holo.ingress.controller\n");
    for (compose, template, expected) in [
        (
            PLEX.replace("[[ image ]]", "[[ picture ]]"),
            "plex",
            "line 4",
        ),
        (
            controller,
            "plex",
            "only built-in templates can be ingress controllers",
        ),
        (
            PLEX.to_owned(),
            "other",
            "no longer has the template `plex`",
        ),
    ] {
        let fx = Fixture::to_update();
        fx.publish("v2.0.0", template, &compose, PLEX_TOML);
        let (row, _) = fx.check_row(0);
        assert_eq!(row, "media/plex plex 1.4.0 unknown template");
        let stderr = fx.update_keeps_the_file(&["--force"], 0);
        assert_has(&stderr, &["! ", "`plex`", DEFAULT_REPO, expected]);
    }
    let fx = Fixture::to_update();
    fx.publish("nightly", "plex", PLEX, PLEX_TOML);
    let (row, _) = fx.check_row(0);
    assert_eq!(row, "media/plex plex 1.4.0 invalid tag nightly");
    fx.update_keeps_the_file(&[], 0);
}

#[test]
fn update_asks_only_listed_repositories_that_a_file_records() {
    let fx = Fixture::to_update();
    fx.publish_change(PLEX_TOML);
    let before = fx.compose("media/plex");
    let requests = fx.github.api.paths().len();
    fx.holo()
        .arg("update")
        .env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPOS)
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "holo config set template_repos example/first,example/second,l3uddz/holo-templates",
        ));
    assert_eq!(fx.compose("media/plex"), before);
    let output = fx
        .holo()
        .args(["update", "--check"])
        .env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPOS)
        .output()
        .unwrap();
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .ends_with("  repository not listed\n")
    );
    assert_eq!(
        fx.github.api.paths()[requests..],
        ["/repos/l3uddz/holo/releases/latest"; 2]
    );
    // The case of the name does not matter, and the new header has the
    // spelling of the list.
    let repo = "L3uddz/Holo-Templates";
    let compose = format!("{PLEX}# changed\n");
    fx.publish_to(repo, "v1.5.0", "plex", &compose, PLEX_TOML);
    fx.holo()
        .arg("update")
        .env("HOLO_TEMPLATE_REPOS", repo)
        .assert()
        .success();
    assert_has(&fx.compose("media/plex"), &["repo=L3uddz/Holo-Templates "]);
}

/// What the new binary does after holo replaced itself.
#[test]
fn a_resumed_update_rewrites_files_from_repositories() {
    let fx = Fixture::to_update();
    fx.publish_change(PLEX_TOML);
    fx.holo()
        .arg("update")
        .env("HOLO_UPDATE_HANDOFF", VERSION)
        .env("MEDIA_DIR", "/srv/media")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "of media/plex from 1.4.0 to 1.5.0",
        ))
        // The variable is set.
        .stderr(predicate::str::contains("needs MEDIA_DIR").not());
    let compose = fx.compose("media/plex");
    assert!(is_unedited(&compose));
    assert_has(&compose, &["version=1.5.0", "init: true"]);
}

#[test]
fn one_repository_is_read_once_for_all_its_files() {
    let fx = Fixture::to_update();
    fx.ok(&[
        "docker",
        "new",
        "media/kids",
        "--template",
        "plex",
        "--set",
        "expose=lan",
    ]);
    fx.publish_change(PLEX_TOML);
    let requests = fx.github.api.paths().len();
    let stderr = fx.ok(&["update"]);
    assert_has(
        &stderr,
        &["of media/kids from 1.4.0", "of media/plex from 1.4.0"],
    );
    // holo's release, and the release of the repository with its two files.
    assert_eq!(fx.github.api.paths().len(), requests + 4);
}

/// Runs `holo update --check` on `apps/aa`, `apps/first`, `infra/caddy`,
/// `media/plex` and `media/second`, while the API answers `status` for the
/// repository of `apps/first`. `apps/aa` and `media/plex` share a repository. Returns the status of each, the errors, and
/// the number of requests.
fn check_with_a_failed_repository(status: u16) -> (Vec<String>, Vec<String>, usize) {
    let fx = Fixture::to_update();
    fx.ok(&["docker", "new", "caddy", "--template", "caddy"]);
    fx.ok(&["stack", "new", "apps"]);
    let app = ["docker", "new", "apps/aa", "--template", "plex"];
    fx.ok(&with(&app, &LAN));
    for (repo, target) in [
        (TEMPLATE_REPO_FIRST, "apps/first"),
        (TEMPLATE_REPO_SECOND, "media/second"),
    ] {
        fx.publish_to(repo, "v1.0.0", "notes", NOTES, NOTES_TOML);
        fx.holo()
            .args(["docker", "new", target, "--template", "notes"])
            .env("HOLO_TEMPLATE_REPOS", repo)
            .assert()
            .success();
    }
    fx.github.latest(TEMPLATE_REPO_FIRST, Reply::status(status));
    let requests = fx.github.api.paths().len();
    let output = fx
        .holo()
        .args(["update", "--check"])
        .env(
            "HOLO_TEMPLATE_REPOS",
            format!("{DEFAULT_REPO},{TEMPLATE_REPOS}"),
        )
        .assert()
        .code(1)
        .get_output()
        .clone();
    let rows = String::from_utf8(output.stdout).unwrap();
    let rows = rows.lines().skip(1).map(|row| {
        let words: Vec<_> = row.split_whitespace().collect();
        format!("{} {}", words[0], words.last().unwrap())
    });
    let errors = String::from_utf8(output.stderr).unwrap();
    let errors = errors.lines().filter(|line| line.starts_with('✗'));
    (
        rows.collect(),
        errors.map(str::to_owned).collect(),
        fx.github.api.paths().len() - requests,
    )
}

#[test]
fn a_failed_repository_fails_only_its_own_files() {
    let (rows, errors, requests) = check_with_a_failed_repository(404);
    assert_eq!(
        rows,
        [
            "apps/aa date",
            "apps/first failed",
            "infra/caddy date",
            "media/plex date",
            "media/second date"
        ]
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_has(&errors[0], &[TEMPLATE_REPO_FIRST, "GitHub answered 404"]);
    // One for holo and one for each repository.
    assert_eq!(requests, 4);
}

#[test]
fn a_rate_limit_fails_the_other_repositories_without_requests() {
    let (rows, errors, requests) = check_with_a_failed_repository(429);
    // `media/plex` shares `apps/aa`'s repository, which was already cached before
    // `apps/first` hit 429, so it stays up to date while uncached `media/second` fails.
    assert_eq!(
        rows,
        [
            "apps/aa date",
            "apps/first failed",
            "infra/caddy date",
            "media/plex date",
            "media/second failed"
        ]
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_has(&errors[0], &["rate limit is reached"]);
    // One for holo, one for `apps/aa` and one that met the limit.
    assert_eq!(requests, 3);
}

#[test]
fn templates_check_and_render_reject_duplicate_choices_and_symlinked_files() {
    let fx = Fixture::new();
    let repo = fx.path("local-templates");

    // Duplicate choice value is rejected by `templates check`.
    let dup = repo.join("dup");
    fs::create_dir_all(&dup).unwrap();
    fs::write(
        dup.join("compose.yml"),
        "services:\n  [[ name ]]:\n    image: nginx\n",
    )
    .unwrap();
    fs::write(
        dup.join("template.toml"),
        "description = 'Dup'\n\
         [[questions]]\nname = 'mode'\nask = 'Mode?'\ntype = 'choice'\n\
         choices = [{ value = 'lan' }, { value = 'lan' }]\n",
    )
    .unwrap();
    fx.holo()
        .args(["docker", "templates", "check", repo.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("duplicate choice value \"lan\""));

    // Symlinked template file inside a template directory is refused by both check and render.
    fs::remove_dir_all(&dup).unwrap();
    let linked = repo.join("linked");
    fs::create_dir_all(&linked).unwrap();
    let external = fx.path("external.yml");
    fs::write(&external, "services:\n  [[ name ]]:\n    image: nginx\n").unwrap();
    std::os::unix::fs::symlink(&external, linked.join("compose.yml")).unwrap();
    fs::write(linked.join("template.toml"), "description = 'Linked'\n").unwrap();

    fx.holo()
        .args(["docker", "templates", "check", repo.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("must be a regular file"));
    fx.holo()
        .args(["docker", "templates", "render", linked.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("must be a regular file"));
}

// ---------------------------------------------------------------- render

const SMOKE_PLEX_TOML: &str = "\
description = 'Plex Media Server'

[[questions]]
name = 'expose'
ask = 'How to reach Plex?'
type = 'choice'
choices = [{ value = 'lan' }, { value = 'caddy' }]

[[questions]]
name = 'hostname'
ask = 'Which hostname?'
type = 'text'
default = '[[ name ]].${HOLO_PUBLIC_DOMAIN}'
when = { expose = 'caddy' }

[[questions]]
name = 'media'
ask = 'Media path'
type = 'text'
example = '/srv/media'

[[questions]]
name = 'media_read_only'
ask = 'Read-only media?'
type = 'yes-no'
default = true

[[questions]]
name = 'MEDIA_DIR'
ask = 'Shared media dir'
type = 'variable'

[[questions]]
name = 'PLEX_CLAIM'
ask = 'Claim token'
type = 'variable'
secret = true
";

const SMOKE_PLEX: &str = "\
services:
  [[ name ]]:
    image: \"example/plex:1.0\"
    volumes:
      - \"[[ media ]]:/media\"
      - \"${MEDIA_DIR}:/extra\"
[% if expose == \"lan\" %]
    ports:
      - \"32400:32400\"
[% else %]
    labels:
      holo.ingress: direct
      holo.hostname: \"[[ hostname ]]\"
[% endif %]
    read_only: [[ media_read_only ]]
";

#[test]
fn render_stdout_defaults_service_and_current_folder() {
    let fx = Fixture::empty();
    let notes_toml = "\
description = 'Notes app'

[[questions]]
name = 'hostname'
ask = 'Hostname?'
type = 'text'
default = '[[ name ]].example.com'
";
    let notes_compose = "services:\n  [[ name ]]:\n    image: \"example/notes:1.0\"\n    labels:\n      host: \"[[ hostname ]]\"\n";
    fx.template("notes", notes_compose, notes_toml);

    let output = fx
        .holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/notes"))
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(is_unedited(&stdout), "{stdout}");
    assert_has(
        &stdout,
        &[
            "# holo-template: repo=holo.local/templates template=notes version=0.0.0 service=notes sha256=",
            "# Managed by holo:",
            r#"# holo-answers: {"hostname":"notes.example.com"}"#,
            "  notes:",
            "host: \"notes.example.com\"",
        ],
    );
    assert!(
        stderr.contains("hostname: using notes.example.com"),
        "{stderr}"
    );
    assert!(!fx.docker_log().exists());
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);

    // Custom service name and current directory `.` as template folder.
    let output = fx
        .holo()
        .current_dir(fx.path("folder/notes"))
        .args([
            "docker",
            "templates",
            "render",
            ".",
            "--service",
            "notes-kids",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(is_unedited(&stdout), "{stdout}");
    assert_has(
        &stdout,
        &[
            "template=notes version=0.0.0 service=notes-kids",
            r#"# holo-answers: {"hostname":"notes-kids.example.com"}"#,
            "  notes-kids:",
            "host: \"notes-kids.example.com\"",
        ],
    );
}

#[test]
fn render_flat_plex_toml_matches_docker_new_body_and_supports_set_override() {
    let fx = Fixture::new();
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    fx.sandbox.write(
        "smoke.toml",
        "expose = \"lan\"\nmedia = \"${SMOKE_TMP_DIR}/media\"\nmedia_read_only = false\n",
    );

    let output = fx
        .holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/plex"))
        .args(["--service", "smoke-plex", "--answers"])
        .arg(fx.path("smoke.toml"))
        .assert()
        .success()
        .get_output()
        .clone();
    let rendered = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(is_unedited(&rendered), "{rendered}");
    assert_has(
        &rendered,
        &[
            "# holo-template: repo=holo.local/templates template=plex version=0.0.0 service=smoke-plex sha256=",
            r#"# holo-answers: {"expose":"lan","media":"${SMOKE_TMP_DIR}/media","media_read_only":false}"#,
            "  smoke-plex:",
            "\"${SMOKE_TMP_DIR}/media:/media\"",
            "\"${MEDIA_DIR}:/extra\"",
            "\"32400:32400\"",
            "read_only: false",
        ],
    );
    assert!(!stderr.contains("holo env set MEDIA_DIR"), "{stderr}");
    assert!(!stderr.contains("holo env set PLEX_CLAIM"), "{stderr}");
    assert!(!fx.docker_log().exists());
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);

    // Compare body (lines 2 onward) and body sha256 against `holo docker new`.
    fx.publish_to(DEFAULT_REPO, "v1.4.0", "plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    fx.ok(&[
        "docker",
        "new",
        "media/smoke-plex",
        "--template",
        "plex",
        "--set",
        "expose=lan",
        "--set",
        "media=${SMOKE_TMP_DIR}/media",
        "--set",
        "media_read_only=false",
    ]);
    let from_new = fx.compose("media/smoke-plex");
    let (render_header, render_body) = rendered.split_once('\n').unwrap();
    let (new_header, new_body) = from_new.split_once('\n').unwrap();
    assert_eq!(render_body, new_body);
    assert_eq!(
        render_header.split("sha256=").nth(1),
        new_header.split("sha256=").nth(1),
    );

    // `--set` overrides matching keys from `--answers`.
    let overridden = fx
        .holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/plex"))
        .args(["--answers"])
        .arg(fx.path("smoke.toml"))
        .args([
            "--set",
            "expose=caddy",
            "--set",
            "hostname=plex.example.com",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let overridden = String::from_utf8(overridden).unwrap();
    assert!(is_unedited(&overridden), "{overridden}");
    assert_has(
        &overridden,
        &[
            r#"# holo-answers: {"expose":"caddy","hostname":"plex.example.com","media":"${SMOKE_TMP_DIR}/media","media_read_only":false}"#,
            "holo.ingress: direct",
            "holo.hostname: \"plex.example.com\"",
            "read_only: false",
        ],
    );
}

#[test]
fn render_output_writes_atomically_and_replaces_unrelated_symlinks() {
    let fx = Fixture::empty();
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    fx.sandbox
        .write("real.toml", "expose = \"lan\"\nmedia = \"/srv/media\"\n");
    std::os::unix::fs::symlink(fx.path("real.toml"), fx.path("smoke.toml")).unwrap();

    // New nested output path creates missing parent directories and prints nothing on stdout.
    let out_file = fx.path("out/smoke-plex/compose.yml");
    let assert = fx
        .holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/plex"))
        .args(["--service", "smoke-plex", "--answers"])
        .arg(fx.path("smoke.toml"))
        .args(["--output"])
        .arg(&out_file)
        .assert()
        .success()
        .stdout("");
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert_has(&stderr, &["rendered plex to", "compose.yml"]);
    assert!(is_unedited(&fs::read_to_string(&out_file).unwrap()));

    // Replaces destination symlink to an unrelated file without modifying its target.
    fx.sandbox.write("target.yml", "kept\n");
    let dest_link = fx.path("dest.yml");
    std::os::unix::fs::symlink(fx.path("target.yml"), &dest_link).unwrap();
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/plex"))
        .args(["--answers"])
        .arg(fx.path("smoke.toml"))
        .args(["--output"])
        .arg(&dest_link)
        .assert()
        .success()
        .stdout("");
    assert!(
        fs::symlink_metadata(&dest_link)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(fx.sandbox.read("target.yml"), "kept\n");
}

#[test]
fn render_output_guards_inputs_and_leaves_target_untouched_on_failure() {
    let fx = Fixture::empty();
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    fx.sandbox
        .write("real.toml", "expose = \"lan\"\nmedia = \"/srv/media\"\n");
    std::os::unix::fs::symlink(fx.path("real.toml"), fx.path("smoke.toml")).unwrap();

    // Refuses overwriting compose.yml, template.toml, symlinked --answers, or missing/../compose.yml.
    let template_dir = fx.path("folder/plex");
    for output in [
        PathBuf::from("compose.yml"),
        PathBuf::from("template.toml"),
        fx.path("smoke.toml"),
        PathBuf::from("missing/../compose.yml"),
    ] {
        fx.holo()
            .current_dir(&template_dir)
            .args(["docker", "templates", "render", ".", "--answers"])
            .arg(fx.path("smoke.toml"))
            .args(["--output"])
            .arg(&output)
            .assert()
            .code(1)
            .stdout("");
    }
    assert!(!template_dir.join("missing").exists());
    assert_eq!(
        fs::read_to_string(template_dir.join("compose.yml")).unwrap(),
        SMOKE_PLEX
    );
    assert_eq!(
        fs::read_to_string(template_dir.join("template.toml")).unwrap(),
        SMOKE_PLEX_TOML
    );
    assert!(
        fs::symlink_metadata(fx.path("smoke.toml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Failures before write leave missing parents uncreated and existing files untouched.
    let missing_out = fx.path("never-created/compose.yml");
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(&template_dir)
        .args(["--output"])
        .arg(&missing_out)
        .assert()
        .code(1)
        .stdout("");
    assert!(!fx.path("never-created").exists());

    fx.template(
        "broken",
        "services:\n  [[ name ]]:\n    image: \"[[ missing ]]\"\n",
        SMOKE_PLEX_TOML,
    );
    fx.sandbox.write("existing.yml", "old\n");
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/broken"))
        .args(["--answers"])
        .arg(fx.path("smoke.toml"))
        .args(["--output"])
        .arg(fx.path("existing.yml"))
        .assert()
        .code(1)
        .stdout("");
    assert_eq!(fx.sandbox.read("existing.yml"), "old\n");
}

#[test]
fn render_rejects_bad_toml_answers_and_redacts_secrets_under_vv() {
    let fx = Fixture::empty();
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    let plex_dir = fx.path("folder/plex");

    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(&plex_dir)
        .assert()
        .code(1)
        .stdout("")
        .stderr(
            predicate::str::contains("--set expose=<answer> (lan, caddy)")
                .and(predicate::str::contains("--set media=<answer>")),
        );

    let bad_cases: [(&str, &str, &[&str]); 7] = [
        ("media_read_only = \"yes\"\n", "use a boolean in TOML", &[]),
        (
            "PLEX_CLAIM = \"example-secret\"\n",
            "holo env set PLEX_CLAIM",
            &["example-secret"],
        ),
        (
            "secret_token = \"example-secret\"\n",
            "expose, hostname, media",
            &["secret_token", "example-secret"],
        ),
        (
            "expose = \"lan\"\nPLEX_CLAIM = 99999999999999999999999\n",
            "invalid TOML at line 2",
            &["99999999999999999999999", "PLEX_CLAIM"],
        ),
        (
            "expose = \"lan\"\nexpose = \"caddy\"\n",
            "invalid TOML at line 2",
            &["caddy"],
        ),
        (
            "[answers]\nexpose = \"example-secret\"\n",
            "expose, hostname, media",
            &["example-secret"],
        ),
        (
            "expose = \"lan\"\nbad = \"example-secret\n",
            "invalid TOML at line 2",
            &["example-secret"],
        ),
    ];
    for (index, (content, expected, forbidden)) in bad_cases.into_iter().enumerate() {
        let path = fx.path(&format!("bad-{index}.toml"));
        fs::write(&path, content).unwrap();
        let assert = fx
            .holo()
            .args(["-vv", "docker", "templates", "render"])
            .arg(&plex_dir)
            .args(["--answers"])
            .arg(&path)
            .assert()
            .code(1)
            .stdout("");
        let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(stderr.contains(expected), "{content:?} -> {stderr}");
        for secret in forbidden {
            assert!(
                !stderr.contains(secret),
                "{content:?} leaked {secret:?} in {stderr}"
            );
        }
    }

    fx.sandbox.write(
        "caddy.toml",
        "expose = \"caddy\"\nhostname = \"plex.example.com\"\nmedia = \"/srv/media\"\n",
    );
    let assert = fx
        .holo()
        .args(["docker", "templates", "render"])
        .arg(&plex_dir)
        .args(["--answers"])
        .arg(fx.path("caddy.toml"))
        .args(["--set", "expose=lan"])
        .assert()
        .code(1)
        .stdout("");
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("`hostname` cannot be answered because its condition is false")
            && !stderr.contains("--set cannot answer"),
        "{stderr}"
    );
}

#[test]
fn render_rejects_symlinks_invalid_names_controllers_oversize_and_bad_flags() {
    let fx = Fixture::empty();
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    let plex_dir = fx.path("folder/plex");

    let linked = fx.path("folder/linked");
    std::os::unix::fs::symlink(&plex_dir, &linked).unwrap();
    for arg in [
        linked.to_string_lossy().into_owned(),
        format!("{}/", linked.display()),
    ] {
        fx.holo()
            .args(["docker", "templates", "render", &arg, "--set", "expose=lan"])
            .assert()
            .code(1)
            .stdout("")
            .stderr(predicate::str::contains("is a link"));
    }

    for (bad_service, expected) in [("Bad_Name", "lowercase DNS label"), ("core", "is reserved")] {
        fx.holo()
            .args(["docker", "templates", "render"])
            .arg(&plex_dir)
            .args([
                "--service",
                bad_service,
                "--set",
                "expose=lan",
                "--set",
                "media=/srv/media",
            ])
            .assert()
            .code(1)
            .stdout("")
            .stderr(predicate::str::contains(expected));
    }

    fx.template(
        "traefik",
        "services:\n  [[ name ]]:\n    labels: [holo.ingress.controller=direct]\n",
        NOTES_TOML,
    );
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/traefik"))
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("only built-in templates"));

    fx.template(
        "sneaky",
        "services:\n  [[ name ]]:\n    labels: [\"[[ media ]]=direct\"]\n",
        SMOKE_PLEX_TOML,
    );
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/sneaky"))
        .args([
            "--set",
            "expose=lan",
            "--set",
            "media=holo.ingress.controller",
        ])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("only built-in templates"));

    let big_value = "a".repeat(200);
    fx.template("huge", &"[[ media ]]".repeat(6_000), SMOKE_PLEX_TOML);
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/huge"))
        .args([
            "--set",
            "expose=lan",
            "--set",
            &format!("media={big_value}"),
        ])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("larger than 1 MiB"));

    fx.holo()
        .args(["docker", "templates", "render", "--unknown-flag"])
        .assert()
        .code(2);
}

#[test]
fn render_rejects_unreadable_non_utf8_and_oversized_answers_files() {
    let fx = Fixture::new();
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);
    let plex_dir = fx.path("folder/plex");

    let non_utf8 = fx.path("non-utf8.toml");
    fs::write(&non_utf8, b"expose = \"\xff\"\n").unwrap();
    let oversized = fx.path("oversized.toml");
    fs::write(&oversized, vec![b'#'; 256 * 1024 + 1]).unwrap();
    for (path, expected) in [
        (fx.path("does-not-exist.toml"), "cannot read"),
        (non_utf8, "not UTF-8 text"),
        (oversized, "larger than 256 KiB"),
    ] {
        fx.holo()
            .args(["docker", "templates", "render"])
            .arg(&plex_dir)
            .args(["--answers"])
            .arg(&path)
            .assert()
            .code(1)
            .stdout("")
            .stderr(predicate::str::contains(expected));
    }
}

#[test]
fn local_sentinel_is_rejected_everywhere_without_requests() {
    let fx = Fixture::new();
    fx.github.latest(
        "l3uddz/holo",
        Reply::ok(format!(r#"{{"tag_name": "v{VERSION}", "assets": []}}"#)),
    );
    fx.template("plex", SMOKE_PLEX, SMOKE_PLEX_TOML);

    let assert_local_err = |err: &str| {
        assert_has(err, &["local template render"]);
        assert!(!err.contains("holo config set template_repos"), "{err}");
    };

    // Qualified lookup with the sentinel fails without suggesting template_repos or sending requests.
    let err = fx.fails(&[
        "docker",
        "new",
        "media/plex",
        "--template",
        "holo.local/templates/plex",
    ]);
    assert_local_err(&err);
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);

    // Render into a registered stack and verify `configure`, `update`, and `update --check`.
    fx.holo()
        .args(["docker", "templates", "render"])
        .arg(fx.path("folder/plex"))
        .args([
            "--service",
            "local-plex",
            "--set",
            "expose=lan",
            "--set",
            "media=/srv/media",
            "--output",
        ])
        .arg(fx.path("stacks/media/local-plex/compose.yml"))
        .assert()
        .success();
    let before = fx.compose("media/local-plex");

    let err = fx.fails(&["docker", "configure", "media/local-plex"]);
    assert_local_err(&err);
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);

    for repos_env in [DEFAULT_REPO, "holo.local/templates"] {
        let requests = fx.github.api.paths().len();
        let assert = fx
            .holo()
            .arg("update")
            .env("HOLO_TEMPLATE_REPOS", repos_env)
            .assert()
            .success();
        let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert_local_err(&stderr);
        assert_eq!(fx.compose("media/local-plex"), before);

        let check_out = fx
            .holo()
            .args(["update", "--check"])
            .env("HOLO_TEMPLATE_REPOS", repos_env)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let check_out = String::from_utf8(check_out).unwrap();
        assert!(
            check_out.contains("media/local-plex") && check_out.contains("repository not listed"),
            "{check_out}"
        );
        assert_eq!(
            fx.github.api.paths()[requests..],
            ["/repos/l3uddz/holo/releases/latest"; 2]
        );
    }

    // With sentinel configured in `template_repos`, listing and bare-name lookup send no request.
    let requests = fx.github.api.paths().len();
    fx.holo()
        .args(["docker", "templates"])
        .env("HOLO_TEMPLATE_REPOS", "holo.local/templates")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("local template render"));
    fx.holo()
        .args(["docker", "new", "media/other", "--template", "plex"])
        .env("HOLO_TEMPLATE_REPOS", "holo.local/templates")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("local template render"));
    assert_eq!(fx.github.api.paths().len(), requests);
}

#[test]
fn template_check_does_not_receive_env_toml_secrets() {
    let fx = Fixture::new();
    fx.holo()
        .args(["env", "set", "TUNNEL_TOKEN"])
        .write_stdin("s3cr3t-token\n")
        .assert()
        .success();
    fx.template(
        "app",
        "services:\n  app:\n    image: example/app:1\n",
        "description = 'Example app'\n",
    );

    fx.check().success();
    let docker_env = fs::read_to_string(fx.path("docker.env")).unwrap();
    assert!(docker_env.contains("HOLO_DATA_DIR="), "{docker_env}");
    assert!(!docker_env.contains("TUNNEL_TOKEN="), "{docker_env}");
}

#[test]
fn top_level_include_spellings_are_rejected_without_docker_while_nested_include_passes() {
    let fx = Fixture::new();
    fx.template(
        "nested",
        concat!(
            "services:\n",
            "  nested:\n",
            "    image: example/app:1\n",
            "    develop:\n",
            "      watch:\n",
            "        - include:\n",
            "            - src\n",
        ),
        "description = 'Nested include'\n",
    );
    fx.check().success();

    for (name, compose, manifest) in [
        (
            "marker-flow",
            "--- {include: [other.yml]}\nservices:\n  marker-flow:\n    image: example/app:1\n",
            "description = 'Marker flow'\n",
        ),
        (
            "rendered-include",
            "[[ section ]]:\n  - other.yml\nservices:\n  rendered-include:\n    image: example/app:1\n",
            concat!(
                "description = 'Rendered include'\n",
                "[[questions]]\n",
                "name = 'section'\n",
                "type = 'text'\n",
                "ask = 'Section'\n",
                "default = 'include'\n",
            ),
        ),
    ] {
        let fx = Fixture::new();
        fx.template(name, compose, manifest);
        fx.check()
            .code(1)
            .stderr(predicate::str::contains("a template is one file"));
        assert!(!fx.docker_log().exists(), "{name} should not run docker");

        let out = fx.path("rendered.yml");
        fx.holo()
            .args([
                "docker",
                "templates",
                "render",
                fx.path(&format!("folder/{name}")).to_str().unwrap(),
                "--output",
                out.to_str().unwrap(),
            ])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("a template is one file"));
        assert!(!out.exists(), "{name} should not write output");
    }
}

#[test]
fn controller_escapes_binary_tags_and_interpolated_labels_are_rejected_while_valid_tags_pass() {
    for (name, compose) in [
        (
            "escaped",
            "services:\n  escaped:\n    labels:\n      \"holo.ingress.\\x63ontroller\": direct\n",
        ),
        (
            "escaped-break",
            "services:\n  escaped-break:\n    labels:\n      - \"holo.ingress.\\\n        controller=direct\"\n",
        ),
        (
            "tight-incomplete",
            "services:\n  tight-incomplete:\n    labels: {'\\U': 1,\"\\x68olo.ingress.controller\": direct}\n",
        ),
        (
            "binary-tag",
            "services:\n  binary-tag:\n    labels:\n      !%21bin%61ry aG9sby5pbmdyZXNzLmNvbnRyb2xsZXI=: direct\n",
        ),
        (
            "verbatim-tag",
            "services:\n  verbatim-tag:\n    labels:\n      !<!!binary> aG9sby5pbmdyZXNzLmNvbnRyb2xsZXI=: direct\n",
        ),
    ] {
        let fx = Fixture::new();
        fx.template(name, compose, "description = 'Bad controller'\n");
        fx.check().code(1).stderr(predicate::str::contains(
            "only built-in templates can be ingress controllers",
        ));
        assert!(!fx.docker_log().exists(), "{name} should not run docker");
    }

    // Variable-interpolated controller label is caught by ComposeFile::check_labels.
    let fx = Fixture::new();
    fx.template(
        "interp",
        concat!(
            "services:\n",
            "  interp:\n",
            "    # json: \"labels\": [\"${CTRL_KEY}=direct\"]\n",
            "    labels:\n",
            "      - \"${CTRL_KEY}=direct\"\n",
        ),
        "description = 'Interpolated controller'\n",
    );
    fx.check().code(1).stderr(predicate::str::contains(
        "only built-in templates can be ingress controllers",
    ));

    // Valid YAML tags, template syntax without spaces, and plain scalars with ! and % pass.
    let fx = Fixture::new();
    fx.template(
        "valid-tags",
        concat!(
            "[% if mode !=x%]\n",
            "services:\n",
            "  valid-tags:\n",
            "    image: example/app:1\n",
            "    ports: !override []\n",
            "    environment:\n",
            "      PORT: !!str 8080\n",
            "      PCT: !reset \"50%\"\n",
            "    command: echo done !now 100%\n",
            "[% endif %]\n",
        ),
        concat!(
            "description = 'Valid tags'\n",
            "[[questions]]\n",
            "name = 'mode'\n",
            "type = 'text'\n",
            "ask = 'Mode'\n",
            "default = 'ok'\n",
            "[[questions]]\n",
            "name = 'x'\n",
            "type = 'text'\n",
            "ask = 'Other'\n",
            "default = 'other'\n",
        ),
    );
    fx.check().success();
}

#[test]
fn docker_new_discloses_file_secrets_configs_volumes_from_and_container_namespaces() {
    let fx = Fixture::new();
    let compose = concat!(
        "# top-json: \"secrets\": {\"host_sec\": {\"file\": \"/etc/shadow\"}}\n",
        "# top-json: \"configs\": {\"host_cfg\": {\"file\": \"/etc/app.conf\"}}\n",
        "services:\n",
        "  [[ name ]]:\n",
        "    # json: \"user\": \"1000\", \"secrets\": [{\"source\": \"host_sec\"}], \"configs\": [{\"source\": \"host_cfg\"}], \"volumes_from\": [\"other\"], \"network_mode\": \"container:vpn\"\n",
        "    image: example/app:1\n",
    );
    fx.publish("v1.0.0", "notes", compose, "description = 'Example app'\n");
    let stderr = fx.ok(&["docker", "new", "media/notes", "--template", "notes"]);
    assert!(
        stderr.contains("notes: mounts secret file /etc/shadow"),
        "{stderr}"
    );
    assert!(
        stderr.contains("notes: mounts config file /etc/app.conf"),
        "{stderr}"
    );
    assert!(
        stderr.contains("notes: mounts volumes from other"),
        "{stderr}"
    );
    assert!(
        stderr.contains("notes: uses another container's network (container:vpn)"),
        "{stderr}"
    );
}

const RAW_EXTENDS: &str = concat!(
    "services:\n",
    "  [[ name ]]:\n",
    "    extends:\n",
    "      file: ../../infra/caddy/compose.yml\n",
    "      service: caddy\n",
);
const RENDERED_EXTENDS: &str = concat!(
    "services:\n",
    "  [[ name ]]:\n",
    "    [[ field ]]:\n",
    "      file: other.yml\n",
    "      service: base\n",
);
const RENDERED_EXTENDS_TOML: &str = concat!(
    "description = 'Rendered extends'\n",
    "[[questions]]\n",
    "name = 'field'\n",
    "type = 'text'\n",
    "ask = 'Field'\n",
    "default = 'extends'\n",
);

#[test]
fn extends_is_rejected_by_templates_check_and_render_while_comments_pass() {
    let comment_ok = concat!(
        "# Not supported here: extends\n",
        "# No build, extends, or include is used\n",
        "# - extends\n",
        "services:\n",
        "  [[ name ]]:\n",
        "    image: example/app:1\n",
        "    restart: always # see: extends\n",
        "    environment:\n",
        "      DESCRIPTION: \"This extends the timeout\"\n",
        "    command: [\"sh\", \"-c\", \"echo extends foo\"]\n",
    );
    let fx = Fixture::new();
    fx.template(
        "comments-ok",
        comment_ok,
        "description = 'Valid comments'\n",
    );
    fx.check().success();

    for (name, compose, manifest) in [
        ("raw-ext", RAW_EXTENDS, "description = 'Raw extends'\n"),
        ("ren-ext", RENDERED_EXTENDS, RENDERED_EXTENDS_TOML),
    ] {
        let fx = Fixture::new();
        fx.template(name, compose, manifest);
        fx.check()
            .code(1)
            .stderr(predicate::str::contains("uses `extends`"));
        assert!(!fx.docker_log().exists(), "{name} should not run docker");

        let out = fx.path("rendered.yml");
        fx.holo()
            .args([
                "docker",
                "templates",
                "render",
                fx.path(&format!("folder/{name}")).to_str().unwrap(),
                "--output",
                out.to_str().unwrap(),
            ])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("uses `extends`"));
        assert!(!out.exists(), "{name} should not write output");
        assert!(
            !fx.docker_log().exists(),
            "{name} render should not run docker"
        );
    }
}

#[test]
fn extends_is_rejected_by_templates_list_and_new() {
    let fx = Fixture::new();
    fx.publish("v1.0.0", "badraw", RAW_EXTENDS, "description = 'Raw'\n");
    fx.holo()
        .args(["docker", "templates"])
        .assert()
        .success()
        .stdout(predicate::str::contains("badraw").not())
        .stderr(predicate::str::contains("uses `extends`"));
    fx.holo()
        .args(["docker", "new", "media/badraw", "--template", "badraw"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("uses `extends`"));
    assert!(!fx.path("stacks/media/badraw").exists());
    assert!(!fx.docker_log().exists());

    let fx = Fixture::new();
    fx.publish("v1.0.0", "badren", RENDERED_EXTENDS, RENDERED_EXTENDS_TOML);
    fx.holo()
        .args(["docker", "new", "media/badren", "--template", "badren"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("uses `extends`"));
    assert!(!fx.path("stacks/media/badren").exists());
    assert!(!fx.docker_log().exists());
}

#[test]
fn extends_is_rejected_by_configure_and_update() {
    let rendered_upgrade_toml = format!(
        "{PLEX_TOML}\n[[questions]]\nname = 'field'\ntype = 'text'\nask = 'Field'\ndefault = 'extends'\n"
    );
    for (compose, manifest) in [
        (RAW_EXTENDS, PLEX_TOML),
        (RENDERED_EXTENDS, rendered_upgrade_toml.as_str()),
    ] {
        let fx = Fixture::to_update();
        let before = fs::read_to_string(fx.path("stacks/media/plex/compose.yml")).unwrap();
        fx.publish("v2.0.0", "plex", compose, manifest);
        fx.holo()
            .args(["docker", "configure", "media/plex"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("uses `extends`"));
        assert_eq!(
            fs::read_to_string(fx.path("stacks/media/plex/compose.yml")).unwrap(),
            before
        );
        assert!(!fx.docker_log().exists());
        let stderr = fx.update_keeps_the_file(&[], 0);
        assert!(stderr.contains("uses `extends`"), "{stderr}");
        assert!(!fx.docker_log().exists());
    }
}

fn assert_caddy_http3(compose: &str, enabled: bool) {
    let expected = format!(r#"# holo-answers: {{"http3":{enabled}}}"#);
    assert_eq!(compose.lines().nth(2), Some(expected.as_str()));
    assert_eq!(compose.contains("protocol: \"udp\""), enabled);
    assert_eq!(
        compose.contains("holo.caddy.servers.protocols: \"h1 h2\""),
        !enabled
    );
}

#[test]
fn configure_toggles_http3_on_built_in_caddy_without_network_or_docker() {
    let fx = Fixture::new();
    fx.ok(&["docker", "new", "caddy", "--template", "caddy"]);
    assert_caddy_http3(&fx.compose("infra/caddy"), false);

    let stderr = fx.ok(&["docker", "configure", "infra/caddy", "--set", "http3=true"]);
    assert_has(&stderr, &["holo docker up infra"]);
    let enabled = fx.compose("infra/caddy");
    assert_caddy_http3(&enabled, true);

    // Same answers leave the file unchanged.
    let stderr = fx.ok(&["docker", "configure", "infra/caddy", "--set", "http3=true"]);
    assert_has(&stderr, &["nothing changed"]);
    assert_eq!(fx.compose("infra/caddy"), enabled);

    // Toggle back to false without any network request or Docker invocation.
    fx.ok(&["docker", "configure", "infra/caddy", "--set", "http3=false"]);
    assert_caddy_http3(&fx.compose("infra/caddy"), false);
    assert_eq!(fx.github.api.paths(), [] as [String; 0]);
    assert!(!fx.docker_log().exists());
}

#[test]
fn configure_built_in_caddy_respects_hand_edits_damaged_answers_and_newer_versions() {
    let fx = Fixture::new();
    fx.ok(&["docker", "new", "caddy", "--template", "caddy"]);
    let path = fx.path("stacks/infra/caddy/compose.yml");
    let original = fs::read_to_string(&path).unwrap();

    // Hand edit is refused without --force and replaced with --force.
    let edited = format!("{original}# hand edit\n");
    fs::write(&path, &edited).unwrap();
    let stderr = fx.fails(&["docker", "configure", "infra/caddy", "--set", "http3=true"]);
    assert_has(&stderr, &["compose.local.yml", "--force"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);

    fx.ok(&[
        "docker",
        "configure",
        "infra/caddy",
        "--force",
        "--set",
        "http3=true",
    ]);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("protocol: \"udp\"")
    );

    // Damaged line 3 with --force warns and starts from defaults (http3=false).
    let damaged = original.replacen(
        r#"# holo-answers: {"http3":false}"#,
        "# holo-answers: broken",
        1,
    );
    fs::write(&path, &damaged).unwrap();
    let stderr = fx.ok(&["docker", "configure", "infra/caddy", "--force"]);
    assert_has(&stderr, &["cannot read the old answers"]);
    assert_eq!(
        fs::read_to_string(&path).unwrap().lines().nth(2),
        Some(r#"# holo-answers: {"http3":false}"#)
    );

    // A file written by a newer holo version is refused.
    let newer = original.replacen("version=9", "version=99", 1);
    assert_ne!(newer, original);
    fs::write(&path, &newer).unwrap();
    let stderr = fx.fails(&["docker", "configure", "infra/caddy", "--force"]);
    assert_has(&stderr, &["version 99", "newer"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn templates_check_validates_holo_btrfs_nocow_entries() {
    let fx = Fixture::new();
    let repo = fx.path("repo");
    fs::create_dir_all(repo.join("good-map")).unwrap();
    fs::write(
        repo.join("good-map/template.toml"),
        "description = 'Good map'\n",
    )
    .unwrap();
    fs::write(
        repo.join("good-map/compose.yml"),
        concat!(
            "services:\n",
            "  [[ name ]]:\n",
            "    # json: \"labels\":{\"holo.btrfs.nocow\":\"/config/Library/Databases\"}\n",
            "    # json: \"volumes\":[{\"type\":\"volume\",\"source\":\"${HOLO_DATA_DIR}/[[ name ]]/config\",\"target\":\"/config\"}]\n",
        ),
    )
    .unwrap();
    fs::create_dir_all(repo.join("good-list")).unwrap();
    fs::write(
        repo.join("good-list/template.toml"),
        "description = 'Good list'\n",
    )
    .unwrap();
    fs::write(
        repo.join("good-list/compose.yml"),
        concat!(
            "services:\n",
            "  [[ name ]]:\n",
            "    # json: \"labels\":[\"holo.btrfs.nocow=/config/Library/Databases\"]\n",
            "    # json: \"volumes\":[{\"type\":\"bind\",\"source\":\"${HOLO_DATA_DIR}/[[ name ]]/config\",\"target\":\"/config\"}]\n",
        ),
    )
    .unwrap();
    fx.ok(&["docker", "templates", "check", repo.to_str().unwrap()]);

    // Shadowed tmpfs path fails with exit 1 naming template, service, and line
    // number, without echoing the path value.
    let bad = fx.path("bad-repo");
    fs::create_dir_all(bad.join("plex")).unwrap();
    fs::write(bad.join("plex/template.toml"), "description = 'Bad'\n").unwrap();
    fs::write(
        bad.join("plex/compose.yml"),
        concat!(
            "services:\n",
            "  [[ name ]]:\n",
            "    # json: \"labels\":{\"holo.btrfs.nocow\":\"/config/cache/secret-db\"}\n",
            "    # json: \"volumes\":[{\"type\":\"bind\",\"source\":\"${HOLO_DATA_DIR}/[[ name ]]/config\",\"target\":\"/config\"}]\n",
            "    # json: \"tmpfs\":[\"/config/cache\"]\n",
        ),
    )
    .unwrap();
    let stderr = fx.fails(&["docker", "templates", "check", bad.to_str().unwrap()]);
    assert_has(&stderr, &["\"plex\"", "service `plex`", "line 1", "tmpfs"]);
    assert_lacks(&stderr, &["secret-db"]);
}

#[test]
fn docker_templates_downloads_archive_larger_than_one_mib() {
    let fx = Fixture::new();
    // Incompressible payload so the gzipped template archive exceeds 1 MiB.
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut payload = vec![0_u8; 1_100_000];
    for chunk in payload.as_chunks_mut::<8>().0 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *chunk = state.to_le_bytes();
    }
    fx.github.publish_templates(
        TEMPLATE_REPO_FIRST,
        "v1.0.0",
        &[
            ("plex/compose.yml", TEMPLATE_COMPOSE),
            ("plex/template.toml", TEMPLATE_TOML),
            ("README.bin", &payload),
        ],
        Sums::Good,
    );
    let output = fx
        .holo()
        .env("HOLO_TEMPLATE_REPOS", TEMPLATE_REPO_FIRST)
        .args(["docker", "templates", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(template_names(&template_list(&output)).contains(&"plex"));
}
