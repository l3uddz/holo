//! End-to-end tests of the image step of `holo docker up`: holo removes only
//! the images the stack replaced, against a fake `docker` that keeps a
//! small model of containers, tags and lookups.
#![cfg(unix)]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use assert_cmd::Command;
use tempfile::TempDir;

/// Fake `docker`. It logs each call as `<stack>: <args>`, and the values of
/// `EXAMPLE_ENDPOINT` and `HOLO_DATA_DIR` for each call in `docker-env.log`.
///
/// Per stack directory (`.test-*`): `resolved.json` answers
/// `config --format json`; `containers` and `inspect` answer the project
/// listing, and `up -d` replaces them with `containers-after` and
/// `inspect-after`, and `$HOLO_TEST_DIR/in-use` with `in-use-after`.
///
/// In `$HOLO_TEST_DIR`: `host-containers` and `host-mounts` answer the host
/// listing, whose inspect fails once with `host-inspect-fails-once`, which
/// then replaces `host-containers`, as when a container exits; `tags`
/// answers the tags of images; `images` lists the image IDs on the host
/// (by default those of `tags`), and fails with `images-fails`; `resolve` holds `<reference> <id>` lines
/// for lookups; `image rm` fails for an ID listed in `in-use`, and records
/// the others in `removed`, which `up -d` then refuses to start a container
/// from, as Docker would. `up-fails`, `ps-fails`, `host-ps-fails` and
/// `config-fails` make a step fail.
const DOCKER: &str = r#"#!/bin/sh
echo "$(basename "$PWD"): $*" >> "$HOLO_TEST_DIR/docker.log"
echo "${EXAMPLE_ENDPOINT:-none} ${HOLO_DATA_DIR:-none} $*" >> "$HOLO_TEST_DIR/docker-env.log"
case "$*" in
  "context inspect"*) true ;;
  "network ls"*) echo holo ;;
  *"config --services"*) printf 'app\n' ;;
  *"config --format json"*)
    [ -e "$HOLO_TEST_DIR/config-fails" ] && exit 1
    cat .test-resolved.json ;;
  *" pull") echo Pulled ;;
  *" up -d"*)
    [ -e "$HOLO_TEST_DIR/up-fails" ] && exit 1
    for f in containers inspect; do
      [ -e ".test-$f-after" ] && mv ".test-$f-after" ".test-$f"
    done
    [ -e .test-in-use-after ] && mv .test-in-use-after "$HOLO_TEST_DIR/in-use"
    for image in $(cut -d' ' -f2 .test-inspect 2>/dev/null); do
      grep -qx "$image" "$HOLO_TEST_DIR/removed" 2>/dev/null && { echo "No such image: $image" >&2; exit 1; }
    done
    true ;;
  *" down"*) true ;;
  "ps -a -q --no-trunc --filter"*)
    [ -e "$HOLO_TEST_DIR/ps-fails" ] && exit 1
    cat .test-containers 2>/dev/null; true ;;
  "ps -a -q --no-trunc")
    [ -e "$HOLO_TEST_DIR/host-ps-fails" ] && exit 1
    cat "$HOLO_TEST_DIR/host-containers" 2>/dev/null; true ;;
  ps*) echo controller ;;
  *"{{range .Mounts}}"*)
    if [ -e "$HOLO_TEST_DIR/host-inspect-fails-once" ]; then
      mv "$HOLO_TEST_DIR/host-inspect-fails-once" "$HOLO_TEST_DIR/host-containers"; exit 1
    fi
    cat "$HOLO_TEST_DIR/host-mounts" 2>/dev/null; true ;;
  "container inspect"*) cat .test-inspect 2>/dev/null; true ;;
  *"{{json .RepoTags}}"*) cat "$HOLO_TEST_DIR/tags" ;;
  "image ls -a -q --no-trunc")
    [ -e "$HOLO_TEST_DIR/images-fails" ] && exit 1
    if [ -e "$HOLO_TEST_DIR/images" ]; then cat "$HOLO_TEST_DIR/images"
    else cut -d' ' -f1 "$HOLO_TEST_DIR/tags" 2>/dev/null; true; fi ;;
  "image inspect --format {{.Id}} "*)
    ref="${*##* }"
    id=$(awk -v r="$ref" '$1 == r { print $2; exit }' "$HOLO_TEST_DIR/resolve" 2>/dev/null)
    [ -n "$id" ] || exit 1
    echo "$id" ;;
  "image rm"*)
    id="${*##* }"
    grep -qx "$id" "$HOLO_TEST_DIR/in-use" 2>/dev/null && exit 1
    echo "$id" >> "$HOLO_TEST_DIR/removed"
    echo "Deleted: $id" ;;
esac
"#;

fn bins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("holo-images-bins-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let docker = dir.join("docker");
        fs::write(&docker, DOCKER).unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        dir
    })
}

/// One `<a> <b>` line for each pair.
fn lines(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(a, b)| [*a, " ", *b, "\n"].concat())
        .collect()
}

/// What [`Fixture::removed`] gives when holo removed nothing.
const NONE: Vec<String> = Vec::new();

/// An image ID made of one repeated hex digit.
fn id(digit: char) -> String {
    format!("sha256:{}", digit.to_string().repeat(64))
}

fn short(digit: char) -> String {
    digit.to_string().repeat(12)
}

struct Fixture {
    tmp: TempDir,
}

impl Fixture {
    /// The stack `stack` with the service `app`, whose resolved
    /// configuration names the project `stack` and uses `example/app:2`,
    /// registered as `stack`.
    fn new() -> Self {
        let fx = Self {
            tmp: TempDir::new().unwrap(),
        };
        fx.stack("stack");
        fx.resolve("stack", "stack", r#"{"app":{"image":"example/app:2"}}"#);
        fx.holo()
            .args(["config", "set", "data_dir"])
            .arg(fx.path("appdata"))
            .assert()
            .success();
        fx.holo()
            .args(["stack", "add"])
            .arg(fx.path("stack"))
            .assert()
            .success();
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

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap_or_default()
    }

    fn stack(&self, name: &str) {
        self.write(&format!("{name}/app/app/compose.yml"), "services: {}\n");
    }

    fn resolve(&self, stack: &str, project: &str, services: &str) {
        self.write(
            &format!("{stack}/.test-resolved.json"),
            &format!("{{\"name\":\"{project}\",\"services\":{services}}}"),
        );
    }

    /// A container line of the project listing, in the stack's directory
    /// unless `dir` says otherwise.
    fn row(&self, container: &str, image: &str, oneoff: bool, reference: &str) -> String {
        let dir = self.path("stack");
        let oneoff = if oneoff { "True" } else { "False" };
        format!(
            "{container} {image} {oneoff} {reference} {}\n",
            dir.display()
        )
    }

    /// The project's containers before `up -d` and after it.
    fn containers(&self, before: &[String], after: &[String]) {
        let ids = |rows: &[String]| -> String {
            rows.iter()
                .map(|row| [row.split(' ').next().unwrap(), "\n"].concat())
                .collect()
        };
        self.write("stack/.test-containers", &ids(before));
        self.write("stack/.test-inspect", &before.concat());
        self.write("stack/.test-containers-after", &ids(after));
        self.write("stack/.test-inspect-after", &after.concat());
    }

    /// `<id> <tags json>` lines for `docker image inspect`.
    fn tags(&self, tags: &[(&str, &str)]) {
        self.write("tags", &lines(tags));
    }

    /// `<reference> <id>` lines for the lookups.
    fn lookups(&self, lookups: &[(&str, &str)]) {
        self.write("resolve", &lines(lookups));
    }

    fn holo(&self) -> Command {
        self.holo_in("stack")
    }

    fn holo_in(&self, stack: &str) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("holo"));
        cmd.current_dir(self.path(stack))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bins().display()))
            .env("HOLO_TEST_DIR", self.tmp.path())
            .env("HOLO_CONFIG", self.path("config.toml"))
            .env("XDG_DATA_HOME", self.path("data"));
        cmd
    }

    /// Runs `holo docker up` and returns its stderr; `up` must succeed.
    fn up(&self) -> String {
        let out = self.holo().args(["docker", "up"]).output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "");
        stderr
    }

    fn log(&self) -> String {
        self.read("docker.log")
    }

    /// The image IDs that `image rm` was called with.
    fn removed(&self) -> Vec<String> {
        self.log()
            .lines()
            .filter_map(|line| line.split_once(": image rm --no-prune "))
            .map(|(_, id)| id.to_owned())
            .collect()
    }

    fn lookups_run(&self) -> usize {
        self.log()
            .matches("image inspect --format {{.Id}} ")
            .count()
            - self.log().matches("{{json .RepoTags}}").count()
    }
}

/// The stack replaced `old` with `new` for the container `app`, which used
/// `old` by `reference`.
fn replaced(fx: &Fixture, old: &str, new: &str, reference: &str) {
    fx.containers(
        &[fx.row("c1", old, false, reference)],
        &[fx.row("c2", new, false, "example/app:2")],
    );
}

#[test]
fn an_up_that_replaced_nothing_closes_the_step_with_a_note() {
    let fx = Fixture::new();
    // The container's image stays the same.
    fx.containers(
        &[fx.row("c1", &id('1'), false, "example/app:1")],
        &[fx.row("c2", &id('1'), false, "example/app:1")],
    );
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(
        stderr.contains("\n→ removing images the stack replaced\n· no replaced images to remove\n"),
        "{stderr}"
    );
}

#[test]
fn an_update_by_pull_removes_the_old_image_without_a_lookup() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    let stderr = fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);
    assert_eq!(fx.lookups_run(), 0);
    // The removal sits under its step, which closes with the count.
    assert!(
        stderr.contains(&format!(
            "\n→ removing images the stack replaced\n    removed image {}\n\
             ✓ removed 1 replaced image(s)\n",
            short('1')
        )),
        "{stderr}"
    );
    assert!(stderr.contains("Pulled"), "{stderr}");
    assert!(!stderr.contains("Deleted:"), "{stderr}");
    let log = fx.log();
    assert!(!log.contains("image prune"));
    // The project listing runs right before `up -d`, and again after it.
    let before = log
        .find("stack: ps -a -q --no-trunc --filter label=com.docker.compose.project=stack")
        .unwrap();
    let up = log.find("up -d --remove-orphans").unwrap();
    assert!(before < up);
    assert_eq!(
        log.matches("ps -a -q --no-trunc --filter label=com.docker.compose.project=stack")
            .count(),
        2
    );
}

#[test]
fn each_inspect_names_the_ids_listed_before_it() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.up();
    let log = fx.log();
    let inspects: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("container inspect"))
        .collect();
    assert!(inspects[0].ends_with(" c1"), "{log}");
    assert!(inspects[1].ends_with(" c2"), "{log}");
    let tags = log
        .lines()
        .find(|line| line.contains("{{json .RepoTags}}"))
        .unwrap();
    assert!(tags.ends_with(&format!(" {}", id('1'))), "{log}");
}

#[test]
fn a_new_tag_in_the_compose_file_removes_the_old_image() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "docker.io/example/app:1");
    fx.tags(&[(&id('1'), r#"["example/app:1"]"#)]);
    fx.lookups(&[
        ("docker.io/example/app:1", &id('1')),
        ("example/app:2", &id('2')),
    ]);
    let out = fx.holo().args(["-vv", "docker", "up"]).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert_eq!(fx.removed(), vec![id('1')]);
    assert!(
        fx.log()
            .contains("image inspect --format {{.Id}} docker.io/example/app:1")
    );
    // The debug log shows the lookups with the reference masked.
    assert!(
        stderr.contains("image inspect --format {{.Id}} "),
        "{stderr}"
    );
    assert!(!stderr.contains("example/app"), "{stderr}");
}

#[test]
fn an_old_tag_that_names_another_image_keeps_it() {
    let fx = Fixture::new();
    fx.containers(
        &[
            fx.row("c1", &id('1'), false, "example/app:1"),
            fx.row("c3", &id('3'), false, "example/db:1"),
        ],
        &[fx.row("c2", &id('2'), false, "example/app:2")],
    );
    fx.tags(&[(&id('1'), r#"["example/app:1"]"#), (&id('3'), "[]")]);
    fx.lookups(&[("example/app:1", &id('9')), ("example/app:2", &id('2'))]);
    fx.up();
    assert_eq!(fx.removed(), vec![id('3')]);
}

#[test]
fn a_failed_lookup_keeps_every_image() {
    let fx = Fixture::new();
    fx.containers(
        &[
            fx.row("c1", &id('1'), false, "example/app:1"),
            fx.row("c3", &id('3'), false, "example/db:1"),
        ],
        &[fx.row("c2", &id('2'), false, "example/app:2")],
    );
    fx.tags(&[(&id('1'), r#"["example/app:1"]"#), (&id('3'), "[]")]);
    let out = fx.holo().args(["-vv", "docker", "up"]).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("keeping the replaced images"), "{stderr}");
    assert!(!stderr.contains("example/"), "{stderr}");
}

#[test]
fn a_lookup_that_prints_no_image_id_keeps_every_image() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), r#"["example/app:1"]"#)]);
    fx.lookups(&[("example/app:1", "not-an-id")]);
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("keeping the replaced images"), "{stderr}");
}

#[test]
fn a_failing_image_listing_keeps_every_image() {
    for (file, text) in [("images-fails", ""), ("images", "not-an-id\n")] {
        let fx = Fixture::new();
        replaced(&fx, &id('1'), &id('2'), "example/app:1");
        fx.tags(&[(&id('1'), "[]")]);
        fx.write(file, text);
        let stderr = fx.up();
        assert_eq!(fx.removed(), NONE, "{file}");
        assert!(stderr.contains("not removing replaced images"), "{stderr}");
    }
}

#[test]
fn an_image_used_by_its_id_gives_no_tag() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "01234567");
    fx.tags(&[(&id('1'), r#"["example/app:rollback"]"#)]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
    assert_eq!(fx.lookups_run(), 0);

    // Without a tag, it goes.
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "0123");
    fx.tags(&[(&id('1'), "[]")]);
    fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);
}

#[test]
fn another_tag_or_a_digest_pin_keeps_the_image() {
    for (reference, tags) in [
        ("example/app:1", r#"["example/app:1","example/app:stable"]"#),
        ("example/app:1@sha256:aaaa", r#"["example/app:1"]"#),
        ("example/app:1", r#"["example/app@sha256:aaaa"]"#),
    ] {
        let fx = Fixture::new();
        replaced(&fx, &id('1'), &id('2'), reference);
        fx.tags(&[(&id('1'), tags)]);
        fx.lookups(&[("example/app:1", &id('1')), ("example/app:2", &id('2'))]);
        fx.up();
        assert_eq!(fx.removed(), NONE, "{reference} {tags}");
    }
}

#[test]
fn a_moved_digest_pin_removes_the_old_untagged_image() {
    // As the autoheal template pins `repo:tag@sha256:…`, and an update
    // moves the digest; Docker gives an image pulled by digest no tag.
    let (old, new) = ("example/app:2@sha256:aaaa", "example/app:2@sha256:bbbb");
    let fx = Fixture::new();
    fx.resolve(
        "stack",
        "stack",
        &format!(r#"{{"app":{{"image":"{new}"}}}}"#),
    );
    fx.containers(
        &[fx.row("c1", &id('1'), false, old)],
        &[fx.row("c2", &id('2'), false, new)],
    );
    fx.tags(&[(&id('1'), "[]")]);
    fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);
    assert_eq!(fx.lookups_run(), 0);

    // The same pin after `up` keeps its image.
    let fx = Fixture::new();
    fx.resolve(
        "stack",
        "stack",
        &format!(r#"{{"app":{{"image":"{new}"}}}}"#),
    );
    fx.containers(
        &[fx.row("c1", &id('2'), false, new)],
        &[fx.row("c2", &id('2'), false, new)],
    );
    fx.tags(&[(&id('2'), "[]")]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
}

#[test]
fn down_removes_no_image() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.holo().args(["docker", "down"]).assert().success();
    let log = fx.log();
    assert!(!log.contains("image rm"));
    assert!(!log.contains("image prune"));
}

#[test]
fn a_service_scaled_to_zero_keeps_its_image() {
    let fx = Fixture::new();
    let worker = |replicas: u8| {
        format!(
            r#"{{"worker":{{"image":"local/worker:1","pull_policy":"never","deploy":{{"replicas":{replicas}}}}}}}"#
        )
    };
    fx.resolve("stack", "stack", &worker(0));
    fx.containers(&[fx.row("c1", &id('1'), false, "local/worker:1")], &[]);
    fx.tags(&[(&id('1'), r#"["local/worker:1"]"#)]);
    fx.lookups(&[("local/worker:1", &id('1'))]);
    fx.up();
    assert_eq!(fx.removed(), NONE);

    // Scaled back up, it still finds the image (the fake refuses to start a
    // removed one); nothing is replaced.
    fx.resolve("stack", "stack", &worker(1));
    fx.containers(&[], &[fx.row("c2", &id('1'), false, "local/worker:1")]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
}

#[test]
fn a_declared_tag_that_moved_keeps_no_image() {
    // Two services used one image as `app:blue` and `app:green`. `blue`
    // moved to a new image and its service scaled to zero; the other service
    // switched to `app:3`. Only `green` still names the old image.
    let fx = Fixture::new();
    fx.resolve(
        "stack",
        "stack",
        r#"{"a":{"image":"example/app:blue","deploy":{"replicas":0}},"b":{"image":"example/app:3"}}"#,
    );
    fx.containers(
        &[
            fx.row("c1", &id('1'), false, "example/app:blue"),
            fx.row("c2", &id('1'), false, "example/app:green"),
        ],
        &[fx.row("c3", &id('3'), false, "example/app:3")],
    );
    fx.tags(&[(&id('1'), r#"["example/app:green"]"#)]);
    fx.lookups(&[
        ("example/app:blue", &id('2')),
        ("example/app:green", &id('1')),
    ]);
    fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);

    // While the declared tag still names it, it stays.
    let fx = Fixture::new();
    fx.resolve(
        "stack",
        "stack",
        r#"{"a":{"image":"example/app:green","deploy":{"replicas":0}},"b":{"image":"example/app:3"}}"#,
    );
    fx.containers(
        &[
            fx.row("c1", &id('1'), false, "example/app:blue"),
            fx.row("c2", &id('1'), false, "example/app:green"),
        ],
        &[fx.row("c3", &id('3'), false, "example/app:3")],
    );
    fx.tags(&[(&id('1'), r#"["example/app:green"]"#)]);
    fx.lookups(&[
        ("example/app:blue", &id('2')),
        ("example/app:green", &id('1')),
    ]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
}

#[test]
fn a_service_scaled_to_zero_keeps_an_image_it_names_by_id() {
    for reference in [id('1'), "1111".to_owned()] {
        let fx = Fixture::new();
        fx.resolve(
            "stack",
            "stack",
            &format!(r#"{{"worker":{{"image":"{reference}","deploy":{{"replicas":0}}}}}}"#),
        );
        fx.containers(&[fx.row("c1", &id('1'), false, &reference)], &[]);
        fx.tags(&[(&id('1'), "[]")]);
        fx.up();
        assert_eq!(fx.removed(), NONE, "{reference}");
        assert_eq!(fx.lookups_run(), 0);
    }
}

#[test]
fn a_service_that_names_the_pulled_image_by_id_keeps_it() {
    // `app` pulled a new `example/app:1`; `worker`, scaled to zero, still
    // names the old image by its ID.
    let fx = Fixture::new();
    fx.resolve(
        "stack",
        "stack",
        &format!(
            r#"{{"app":{{"image":"example/app:1"}},"worker":{{"image":"{}","deploy":{{"replicas":0}}}}}}"#,
            id('1')
        ),
    );
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
    assert_eq!(fx.lookups_run(), 0);
}

#[test]
fn a_service_image_missing_from_the_host_does_not_stop_the_cleanup() {
    let fx = Fixture::new();
    fx.resolve(
        "stack",
        "stack",
        r#"{"app":{"image":"example/app:2"},"worker":{"image":"local/missing:1","pull_policy":"never","deploy":{"replicas":0}}}"#,
    );
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), r#"["example/app:1"]"#)]);
    fx.lookups(&[("example/app:1", &id('1'))]);
    fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);
    assert!(!fx.log().contains("local/missing"));
}

#[test]
fn an_image_that_is_already_gone_is_skipped() {
    let fx = Fixture::new();
    fx.containers(
        &[
            fx.row("c1", &id('1'), false, "example/app:1"),
            fx.row("c3", &id('3'), false, "example/db:1"),
        ],
        &[fx.row("c2", &id('2'), false, "example/app:1")],
    );
    // The containerd store dropped the old image when a build moved its tag.
    fx.write("images", &format!("{}\n{}\n", id('2'), id('3')));
    fx.tags(&[(&id('3'), "[]")]);
    let stderr = fx.up();
    assert_eq!(fx.removed(), vec![id('3')]);
    assert!(
        !stderr.lines().any(|line| line.starts_with("! ")),
        "{stderr}"
    );
    let log = fx.log();
    let tags = log
        .lines()
        .find(|line| line.contains("{{json .RepoTags}}"))
        .unwrap();
    assert!(!tags.contains(&id('1')), "{tags}");
}

#[test]
fn an_image_mount_on_the_host_keeps_every_image() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.write("host-containers", "h1\nh2\n");
    fx.write("host-mounts", "h1 bind\nh2 volume image\n");
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(
        stderr.contains("keeping the replaced images: a container on the host has an image mount"),
        "{stderr}"
    );
}

#[test]
fn a_host_listing_that_fails_once_is_tried_again() {
    let fx = Fixture::new();
    fx.write("host-containers", "h1\nh2\n");
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    // A listing that fails once, as when a container exits during it, is
    // tried again.
    fx.write("host-mounts", "h1 bind\n");
    // `h2` exits during the first inspect.
    fx.write("host-inspect-fails-once", "h1\n");
    let stderr = fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);
    assert!(
        !stderr.lines().any(|line| line.starts_with("! ")),
        "{stderr}"
    );
    let log = fx.log();
    let mounts: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("{{range .Mounts}}"))
        .collect();
    assert_eq!(mounts.len(), 2, "{log}");
    assert!(mounts[0].ends_with(" h1 h2"), "{log}");
    assert!(mounts[1].ends_with("{{end}} h1"), "{log}");
    assert_eq!(log.matches(": ps -a -q --no-trunc\n").count(), 2, "{log}");
}

#[test]
fn a_failing_host_listing_keeps_every_image() {
    let fx = Fixture::new();
    fx.write("host-containers", "h1\nh2\n");
    fx.tags(&[(&id('1'), "[]")]);
    fx.write("host-ps-fails", "");
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("not removing replaced images"), "{stderr}");
    fs::remove_file(fx.path("host-ps-fails")).unwrap();
    fx.write("host-mounts", "h1 bind\n");
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("not removing replaced images"), "{stderr}");
}

#[test]
fn a_refused_removal_only_logs() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.write("in-use", &format!("{}\n", id('1')));
    let out = fx.holo().args(["-v", "docker", "up"]).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert_eq!(fx.removed(), vec![id('1')]);
    assert!(!stderr.contains("removed image"), "{stderr}");
    assert!(stderr.contains("no replaced images to remove"), "{stderr}");
    assert!(
        !stderr.lines().any(|line| line.starts_with("! ")),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "could not confirm the removal of image {}",
            short('1')
        )),
        "{stderr}"
    );
}

#[test]
fn every_command_of_the_step_gets_the_environment_of_compose() {
    let fx = Fixture::new();
    fx.holo()
        .args(["env", "set", "EXAMPLE_ENDPOINT"])
        .write_stdin("stored")
        .assert()
        .success();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), r#"["example/app:1"]"#)]);
    fx.lookups(&[("example/app:1", &id('1'))]);
    fx.up();
    assert_eq!(fx.removed(), vec![id('1')]);
    assert_eq!(fx.lookups_run(), 1);
    let expected = format!("stored {} ", fx.path("appdata").display());
    let env = fx.read("docker-env.log");
    let step: Vec<&str> = env
        .lines()
        .filter(|line| {
            line.contains(" ps -a -q --no-trunc")
                || line.contains(" container inspect")
                || line.contains(" image inspect")
                || line.contains(" image ls")
                || line.contains(" image rm")
        })
        .collect();
    assert!(step.len() >= 9, "{env}");
    for line in step {
        assert!(line.starts_with(&expected), "{line}");
    }
    let compose = env.lines().find(|line| line.contains(" up -d")).unwrap();
    assert!(compose.starts_with(&expected), "{compose}");
}

#[test]
fn a_container_of_another_directory_keeps_every_image() {
    let fx = Fixture::new();
    let other = fx.path("elsewhere");
    fs::create_dir_all(&other).unwrap();
    let gone = fx.path("gone");
    for dir in [
        other.display().to_string(),
        String::new(),
        gone.display().to_string(),
    ] {
        let foreign = format!("c9 {} False example/tool:1 {dir}\n", id('9'));
        fx.containers(
            &[fx.row("c1", &id('1'), false, "example/app:1"), foreign],
            &[fx.row("c2", &id('2'), false, "example/app:2")],
        );
        fx.tags(&[(&id('1'), "[]"), (&id('9'), "[]")]);
        let stderr = fx.up();
        assert_eq!(fx.removed(), NONE, "{dir}");
        assert!(
            stderr.contains(
                "not removing replaced images: the container c9 of the Compose project stack \
                 belongs to another directory"
            ),
            "{stderr}"
        );
    }
}

#[test]
fn a_one_off_container_is_not_replaced() {
    let fx = Fixture::new();
    fx.containers(
        &[
            fx.row("c1", &id('1'), false, "example/app:2"),
            fx.row("c3", &id('3'), true, "example/job:1"),
        ],
        &[fx.row("c1", &id('1'), false, "example/app:2")],
    );
    fx.tags(&[]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(!fx.log().contains("{{json .RepoTags}}"));
}

#[test]
fn a_one_off_container_after_up_still_uses_its_image() {
    let fx = Fixture::new();
    fx.containers(
        &[fx.row("c1", &id('1'), false, "example/app:1")],
        &[
            fx.row("c2", &id('2'), false, "example/app:2"),
            fx.row("c3", &id('1'), true, "example/app:1"),
        ],
    );
    fx.tags(&[(&id('1'), "[]")]);
    fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(!fx.log().contains("{{json .RepoTags}}"));
}

#[test]
fn an_incomplete_listing_keeps_every_image() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    // The listing after `up -d` lacks its line.
    fx.write("stack/.test-inspect-after", "");
    fx.tags(&[(&id('1'), "[]")]);
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("not removing replaced images"), "{stderr}");

    // So does a malformed line after `up -d`.
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.write(
        "stack/.test-inspect-after",
        "c2 not-an-id False example/app:2\n",
    );
    fx.tags(&[(&id('1'), "[]")]);
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("not removing replaced images"), "{stderr}");

    // A failing `docker ps` does too.
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.write("ps-fails", "");
    let stderr = fx.up();
    assert_eq!(fx.removed(), NONE);
    assert!(stderr.contains("not removing replaced images"), "{stderr}");
}

#[test]
fn a_first_deploy_lists_the_containers_once() {
    let fx = Fixture::new();
    fx.up();
    let log = fx.log();
    assert_eq!(log.matches("ps -a -q --no-trunc").count(), 1);
    assert!(!log.contains("container inspect"));
    assert!(!log.contains("image rm"));
}

#[test]
fn a_failed_start_removes_nothing() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.write("up-fails", "");
    fx.holo().args(["docker", "up"]).assert().failure();
    let log = fx.log();
    assert_eq!(log.matches("ps -a -q --no-trunc").count(), 1);
    assert!(!log.contains("image rm"));
}

#[test]
fn an_unreadable_configuration_removes_nothing() {
    let fx = Fixture::new();
    replaced(&fx, &id('1'), &id('2'), "example/app:1");
    fx.tags(&[(&id('1'), "[]")]);
    fx.write("config-fails", "");
    fx.up();
    let log = fx.log();
    assert!(log.contains(" pull"));
    assert!(log.contains(" up -d"));
    assert!(!log.contains("ps -a -q --no-trunc"));
    assert!(!log.contains("image rm"));
}

#[test]
fn the_project_filter_uses_the_resolved_name() {
    // As `name: edge` in `compose.yml` or `COMPOSE_PROJECT_NAME` in `.env`
    // resolves it.
    for (file, text) in [
        ("stack/compose.yml", "name: edge\n"),
        ("stack/.env", "COMPOSE_PROJECT_NAME=edge\n"),
    ] {
        let fx = Fixture::new();
        fx.write(file, text);
        fx.resolve("stack", "edge", r#"{"app":{"image":"example/app:2"}}"#);
        fx.up();
        assert!(
            fx.log()
                .contains("ps -a -q --no-trunc --filter label=com.docker.compose.project=edge"),
            "{file}"
        );
    }
}

#[test]
fn up_all_removes_a_shared_image_once_no_stack_uses_it() {
    let fx = Fixture::new();
    fx.stack("other");
    fx.resolve("other", "other", r#"{"app":{"image":"example/app:2"}}"#);
    fx.holo()
        .args(["stack", "add"])
        .arg(fx.path("other"))
        .assert()
        .success();
    // Both stacks used the old image; `other` moves first, while `stack`
    // still uses it, so Docker refuses; `stack` then moves, and removes it.
    let row = |stack: &str, container: &str, image: &str| {
        format!(
            "{container} {image} False example/app:1 {}\n",
            fx.path(stack).display()
        )
    };
    fx.write("in-use", &format!("{}\n", id('1')));
    for (stack, before, after) in [("stack", "s1", "s2"), ("other", "o1", "o2")] {
        fx.write(&format!("{stack}/.test-containers"), &format!("{before}\n"));
        fx.write(
            &format!("{stack}/.test-inspect"),
            &row(stack, before, &id('1')),
        );
        fx.write(
            &format!("{stack}/.test-containers-after"),
            &format!("{after}\n"),
        );
        fx.write(
            &format!("{stack}/.test-inspect-after"),
            &row(stack, after, &id('2')),
        );
    }
    fx.write("stack/.test-in-use-after", "");
    fx.tags(&[(&id('1'), "[]")]);
    let out = fx
        .holo_in("stack")
        .args(["docker", "up", "--all"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fx.log();
    let removals: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("image rm"))
        .map(|line| line.split(':').next().unwrap())
        .collect();
    assert_eq!(removals, vec!["other", "stack"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr
            .matches(&format!("removed image {}", short('1')))
            .count(),
        1
    );
}
