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

/// The only repository in the default list.
const DEFAULT_REPO: &str = "l3uddz/holo-templates";

/// A fake `docker` that records each call. For `compose -f <file> config` it
/// prints the services of that file as JSON: their names, which start at
/// two spaces, with the fields from their `# json:` comments. A `# refuse`
/// comment makes it fail as Compose does for a wrong file.
const DOCKER: &str = r#"#!/bin/sh
echo "$@" >> "$DOCKER_LOG"
file=
while [ $# -gt 0 ]; do
  [ "$1" = -f ] && file=$2
  shift
done
[ -n "$file" ] || exit 0
[ "$(ls -A "$(dirname "$file")")" = compose.yml ] || { echo "not alone" >&2; exit 1; }
if grep -q '# refuse' "$file"; then
  echo "validating $file: services.web additional properties 'imge' not allowed" >&2
  exit 1
fi
awk '
  BEGIN { printf "{\"services\":{" }
  /^[^ #]/ { inside = /^services:/ }
  inside && /^  [^ #].*:$/ {
    gsub(/[ :"]/, "")
    printf "%s\"%s\":{", services++ ? "}," : "", $0
    fields = 0
  }
  /^    # json: / { sub(/^    # json: /, ""); printf "%s%s", fields++ ? "," : "", $0 }
  END { printf "%s}}", services ? "}" : "" }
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
            .env("DOCKER_LOG", self.docker_log());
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
        let mut command = "exec \"$HOLO_TEST_EXE\"".to_owned();
        for arg in args {
            assert!(!arg.contains('\''), "{arg}");
            write!(command, " '{arg}'").unwrap();
        }
        let mut child = std::process::Command::new("script")
            .args(["--quiet", "--return", "--command", &command, "/dev/null"])
            .env_clear()
            .envs(holo.get_envs().map(|(key, value)| (key, value.unwrap())))
            .env("HOLO_TEST_EXE", holo.get_program())
            .stdin(Stdio::piped())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut keys = child.stdin.take().unwrap();
        let mut seen = 0;
        for (prompt, answer) in steps {
            loop {
                let text = String::from_utf8_lossy(&fs::read(&transcript).unwrap()).into_owned();
                if let Some(index) = text[seen..].find(prompt) {
                    seen += index + prompt.len();
                    break;
                }
                assert!(Instant::now() < deadline, "no {prompt:?} in {text}");
                std::thread::sleep(Duration::from_millis(10));
            }
            std::io::Write::write_all(&mut keys, answer.as_bytes()).unwrap();
        }
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                child.kill().unwrap();
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        drop(keys);
        (
            status.success(),
            fs::read_to_string(&transcript).unwrap().replace('\r', ""),
        )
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
            ("[Enter to skip] >", "claim-s3cret\n"),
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
                ("[Enter to skip] >", key),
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
fn set_needs_a_template_with_questions() {
    let fx = Fixture::new();
    let stderr = fx.fails(&[
        "docker",
        "new",
        "caddy",
        "--template",
        "caddy",
        "--set",
        "s3cret",
    ]);
    assert_has(&stderr, &["has no questions"]);
    assert_lacks(&stderr, &["s3cret"]);
    assert!(!fx.path("stacks/infra").exists());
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
            "validating compose.yml: services.web additional properties 'imge' not allowed",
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

#[test]
fn an_unwritable_env_file_stores_nothing_and_creates_no_service() {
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
            ("[Enter to skip] >", "claim-s3cret\n"),
        ],
    );
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!success, "{output}");
    assert_has(&output, &["conf/.env.toml"]);
    assert_lacks(&output, &["claim-s3cret"]);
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
fn services_that_holo_cannot_configure_stay_as_they_are() {
    let fx = Fixture::new();
    fx.publish("v1.4.0", "notes", NOTES, NOTES_TOML);
    fx.ok(&["docker", "new", "media/notes", "--template", "notes"]);
    fx.ok(&["docker", "new", "media/web", "--image", "nginx:1.27"]);
    fx.ok(&["docker", "new", "caddy", "--template", "caddy"]);
    let requests = fx.github.api.paths().len();
    for id in ["media/web", "infra/caddy"] {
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
        &["✗", "\"video\"", "with gpu=true: ", "'imge' not allowed"],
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
    fx.template(
        "many",
        "services:\n  [[ name ]]:\n    image: many\n",
        &manifest,
    );
    fx.check().success().stderr(predicate::str::contains(
        "more than 256 combinations of answers",
    ));
    // Every answer gives the same file.
    assert_eq!(fx.sandbox.read("docker.log").lines().count(), 1);
}
