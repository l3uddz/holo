//! Contract tests of holo's Docker calls against a real Docker daemon.
//!
//! The fakes of `images.rs` and `cli.rs` can't notice when Docker changes
//! what a field means. These tests run the `holo` binary with real
//! `docker compose`, against the daemon on this host, so they change
//! containers, images and networks. Each test is ignored, and fails at once
//! unless `HOLO_TEST_REAL_DOCKER=1`, which only the `docker.yml` workflow
//! sets; run them with `mise run test:docker`, one at a time, because holo
//! reads every container on the host.
//!
//! Every name they make starts with `holo-it-<random>`: stack folders (and
//! so Compose projects), `docker_network`, image repositories and
//! containers. Each image they build carries the label
//! `holo.it=holo-it-<random>`. Cleanup removes only those. A `registry:3`
//! container on a random port of 127.0.0.1 serves the images, because
//! `up` always pulls first.
#![cfg(unix)]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

mod common;

use std::cell::Cell;
use std::collections::hash_map::RandomState;
use std::fmt::Write as _;
use std::fs;
use std::hash::BuildHasher as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::Duration;

use assert_cmd::Command;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

/// The pinned base of every image the tests build.
const BASE: &str = "busybox:1.37.0";

/// The image of the test registry.
const REGISTRY: &str = "registry:3";

/// The manifest types the registry may hold for one tag.
const MANIFEST_TYPES: &str = "application/vnd.oci.image.index.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, \
     application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.v2+json";

/// What holo prints when it removed nothing.
const NONE_REMOVED: &str = "no replaced images to remove";

/// The image store of the daemon under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Store {
    Classic,
    Containerd,
}

/// The daemon's image store, from `docker info`.
fn store() -> Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    *STORE.get_or_init(|| {
        if docker(&["info", "--format", "{{.DriverStatus}}"])
            .contains("io.containerd.snapshotter.v1")
        {
            Store::Containerd
        } else {
            Store::Classic
        }
    })
}

fn run(program: &str, args: &[&str]) -> Output {
    Process::new(program).args(args).output().unwrap()
}

/// Runs `docker` and returns its stdout; it must succeed.
fn docker(args: &[&str]) -> String {
    let out = run("docker", args);
    assert!(
        out.status.success(),
        "docker {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Runs `docker` and returns its stdout, or nothing when it fails.
fn docker_lenient(args: &[&str]) -> String {
    String::from_utf8_lossy(&run("docker", args).stdout).into_owned()
}

/// Runs `curl` and returns its stdout; it must succeed.
fn curl(args: &[&str]) -> String {
    let out = run("curl", args);
    assert!(
        out.status.success(),
        "curl {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The ID of the image that `reference` names, if any.
fn image_id(reference: &str) -> Option<String> {
    let out = run(
        "docker",
        &["image", "inspect", "--format", "{{.Id}}", reference],
    );
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim().to_owned())
}

fn exists(id: &str) -> bool {
    image_id(id).is_some()
}

/// Docker's containers and images, for a failure message.
fn state() -> String {
    format!(
        "containers:\n{}\nimages:\n{}",
        docker_lenient(&["ps", "-a", "--no-trunc"]),
        docker_lenient(&["image", "ls", "-a", "--digests", "--no-trunc"])
    )
}

/// One `holo` run.
struct Run {
    ok: bool,
    stderr: String,
}

struct Fixture {
    tmp: TempDir,
    /// `holo-it-<random>`: the start of every name the test makes, and
    /// `docker_network`.
    prefix: String,
    /// `127.0.0.1:<port>` of the test registry.
    registry: String,
    /// How many images the test built, which makes each build unique.
    builds: Cell<u32>,
}

impl Fixture {
    /// A temporary holo configuration, `config.toml`, and a running test
    /// registry.
    fn new() -> Self {
        assert_eq!(
            std::env::var("HOLO_TEST_REAL_DOCKER").as_deref(),
            Ok("1"),
            "these tests change Docker on this host; they run in CI through \
             `mise run test:docker` with HOLO_TEST_REAL_DOCKER=1"
        );
        let random = RandomState::new().hash_one(std::process::id());
        let mut fx = Self {
            tmp: TempDir::new().unwrap(),
            prefix: format!("holo-it-{:08x}", random & 0xffff_ffff),
            registry: String::new(),
            builds: Cell::new(0),
        };
        fx.configure("config.toml");
        fx.start_registry();
        fx
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.tmp.path().join(relative)
    }

    /// Sets the preferences of the holo configuration `config`.
    fn configure(&self, config: &str) {
        let stacks = self.path("stacks");
        let data = self.path("appdata");
        let tunnel = format!("{}-tunnel", self.prefix);
        let direct = format!("{}-direct", self.prefix);
        let settings = [
            ("data_dir", data.to_str().unwrap()),
            ("stacks_dir", stacks.to_str().unwrap()),
            ("docker_network", self.prefix.as_str()),
            ("tunnel_network", tunnel.as_str()),
            ("direct_network", direct.as_str()),
        ];
        for (key, value) in settings {
            self.holo(config)
                .args(["config", "set", key, value])
                .assert()
                .success();
        }
    }

    /// Starts the registry and waits until it answers.
    fn start_registry(&mut self) {
        let name = format!("{}-registry", self.prefix);
        docker(&[
            "run",
            "-d",
            "--name",
            &name,
            "-p",
            "127.0.0.1::5000",
            REGISTRY,
        ]);
        let port = docker(&["port", &name, "5000/tcp"]);
        port.lines()
            .next()
            .unwrap()
            .trim()
            .clone_into(&mut self.registry);
        let url = format!("http://{}/v2/", self.registry);
        let answers = || {
            run("curl", &["-fsS", "-o", "/dev/null", &url])
                .status
                .success()
        };
        let ready = (0..50).any(|_| {
            let up = answers();
            if !up {
                sleep(Duration::from_millis(200));
            }
            up
        });
        assert!(ready, "the test registry did not answer\n{}", state());
    }

    /// `holo` with the configuration file `config`, outside every stack.
    fn holo(&self, config: &str) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("holo"));
        cmd.current_dir(self.tmp.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("HOLO_CONFIG", self.path(config))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_STATE_HOME", self.path("state"));
        cmd
    }

    /// Runs `holo -v docker up <stack>` with the configuration `config`.
    fn try_up_with(&self, config: &str, stack: &str) -> Run {
        let out = self
            .holo(config)
            .args(["-v", "docker", "up", stack])
            .output()
            .unwrap();
        Run {
            ok: out.status.success(),
            stderr: String::from_utf8(out.stderr).unwrap(),
        }
    }

    /// Runs `holo docker up <stack>`, which must succeed, and returns its
    /// stderr.
    fn up(&self, stack: &str) -> String {
        let result = self.try_up_with("config.toml", stack);
        assert!(result.ok, "up failed:\n{}\n{}", result.stderr, state());
        expect_line(&result.stderr, "stack is up");
        result.stderr
    }

    /// `<registry>/<prefix>/<repo>:<tag>`.
    fn image(&self, repo: &str, tag: &str) -> String {
        format!("{}/{}/{repo}:{tag}", self.registry, self.prefix)
    }

    /// The folder of the stack `name` under `parent`; its name, and so its
    /// Compose project, is `<prefix>-<name>`.
    fn stack_dir(&self, parent: &str, name: &str) -> PathBuf {
        self.path(parent).join(format!("{}-{name}", self.prefix))
    }

    /// Writes the service `service` of the stack in `dir`, from `image`,
    /// with `extra` lines for the service.
    fn service(dir: &Path, service: &str, image: &str, extra: &str) {
        let file = dir.join(service).join("compose.yml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let yaml = format!(
            "services:\n  {service}:\n    image: \"{image}\"\n    stop_grace_period: 0s\n{extra}"
        );
        fs::write(file, yaml).unwrap();
    }

    /// Registers the stack in `dir` with the configuration `config`, under
    /// its folder name.
    fn add(&self, config: &str, dir: &Path) {
        self.holo(config)
            .args(["stack", "add"])
            .arg(dir)
            .assert()
            .success();
    }

    /// The stack `<prefix>-<name>` in `stacks`, with one service `app` from
    /// `image`, registered. Returns its name.
    fn stack(&self, name: &str, image: &str) -> String {
        let dir = self.stack_dir("stacks", name);
        Self::service(&dir, "app", image, "");
        self.add("config.toml", &dir);
        format!("{}-{name}", self.prefix)
    }

    /// Builds a new image, different from every other, as `reference`.
    fn build(&self, reference: &str) {
        let build = self.builds.get() + 1;
        self.builds.set(build);
        let dockerfile = format!(
            "FROM {BASE}\nLABEL holo.it=\"{}\" holo.it.build=\"{build}\"\nCMD [\"sleep\", \"86400\"]\n",
            self.prefix
        );
        let mut child = Process::new("docker")
            .args(["build", "--quiet", "--tag", reference, "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(dockerfile.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "docker build: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Puts a new image into the registry as `<repo>:<tag>` and returns its
    /// digest, without moving any tag on the host: it builds and pushes a
    /// staging tag, copies its manifest to `tag` in the registry, and
    /// removes the staging image from the host.
    fn publish(&self, repo: &str, tag: &str) -> String {
        let stage = format!("stage-{}", self.builds.get() + 1);
        let staged = self.image(repo, &stage);
        self.build(&staged);
        docker(&["push", "--quiet", &staged]);
        let digest = self.copy_tag(repo, &stage, tag);
        docker(&["image", "rm", &staged]);
        digest
    }

    /// Copies the manifest of `<repo>:<from>` to `<repo>:<to>` in the
    /// registry, byte for byte, and returns its digest.
    fn copy_tag(&self, repo: &str, from: &str, to: &str) -> String {
        let url = format!(
            "http://{}/v2/{}/{repo}/manifests/",
            self.registry, self.prefix
        );
        let body = self.path("manifest");
        let body_arg = body.to_str().unwrap();
        let content_type = curl(&[
            "-fsS",
            "-H",
            &format!("Accept: {MANIFEST_TYPES}"),
            "-o",
            body_arg,
            "-w",
            "%{content_type}",
            &format!("{url}{from}"),
        ]);
        curl(&[
            "-fsS",
            "-X",
            "PUT",
            "-H",
            &format!("Content-Type: {}", content_type.trim()),
            "--data-binary",
            &format!("@{body_arg}"),
            &format!("{url}{to}"),
        ]);
        let digest = Sha256::digest(fs::read(&body).unwrap());
        let hex = digest.iter().fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
        format!("sha256:{hex}")
    }

    /// Runs a container `<prefix>-<name>` with `args` after `docker run -d`
    /// or `docker create`.
    fn other(&self, verb: &[&str], name: &str, args: &[&str]) -> String {
        let name = format!("{}-{name}", self.prefix);
        let mut all: Vec<&str> = verb.to_vec();
        all.extend(["--name", &name]);
        all.extend(args);
        docker(&all).trim().to_owned()
    }
}

/// The ID of the one container of `service` in the Compose project
/// `project`.
fn container(project: &str, service: &str) -> String {
    let out = docker(&[
        "ps",
        "-a",
        "-q",
        "--no-trunc",
        "--filter",
        &format!("label=com.docker.compose.project={project}"),
        "--filter",
        &format!("label=com.docker.compose.service={service}"),
    ]);
    let ids: Vec<&str> = out.split_whitespace().collect();
    assert_eq!(
        ids.len(),
        1,
        "containers of {project}/{service}\n{}",
        state()
    );
    ids[0].to_owned()
}

/// Whether the container `id` is running.
fn running(id: &str) -> bool {
    docker(&["container", "inspect", "--format", "{{.State.Running}}", id]).trim() == "true"
}

/// The image ID the container of `service` in `project` runs.
fn image_of(project: &str, service: &str) -> String {
    let container = container(project, service);
    docker(&["container", "inspect", "--format", "{{.Image}}", &container])
        .trim()
        .to_owned()
}

/// Checks that the image `id` is on the host, or gone, after `up` printed
/// `stderr`.
fn expect_image(id: &str, kept: bool, stderr: &str) {
    let what = if kept { "kept" } else { "removed" };
    assert_eq!(
        exists(id),
        kept,
        "image {id} should be {what}\n{stderr}\n{}",
        state()
    );
}

impl Drop for Fixture {
    /// Removes the containers, images and network the test made, and only
    /// those.
    fn drop(&mut self) {
        let containers = docker_lenient(&[
            "ps",
            "-a",
            "-q",
            "--filter",
            &format!("name={}", self.prefix),
        ]);
        remove(&["rm", "-f", "-v"], &containers);
        let images = docker_lenient(&[
            "image",
            "ls",
            "-a",
            "-q",
            "--no-trunc",
            "--filter",
            &format!("label=holo.it={}", self.prefix),
        ]);
        remove(&["image", "rm", "-f"], &images);
        let networks: Vec<String> = docker_lenient(&["network", "ls", "--format", "{{.Name}}"])
            .lines()
            .filter(|name| name.starts_with(&self.prefix))
            .map(str::to_owned)
            .collect();
        if !networks.is_empty() {
            let mut args = vec!["network", "rm"];
            args.extend(networks.iter().map(String::as_str));
            docker_lenient(&args);
        }
    }
}

/// Runs `docker <command> <ids>` for the distinct IDs in `listing`, if any.
fn remove(command: &[&str], listing: &str) {
    let mut ids: Vec<&str> = listing.split_whitespace().collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return;
    }
    let mut args = command.to_vec();
    args.extend(ids);
    docker_lenient(&args);
}

/// Checks that `up` closed the image step with `line`.
fn expect_line(stderr: &str, line: &str) {
    assert!(stderr.contains(line), "expected `{line}`:\n{stderr}");
}

/// A deployed stack `<prefix>-<name>` with the service `app` from
/// `<repo>:1`, and the image it runs.
fn deployed(fx: &Fixture, name: &str) -> (String, String) {
    fx.publish("app", "1");
    let stack = fx.stack(name, &fx.image("app", "1"));
    fx.up(&stack);
    let old = image_of(&stack, "app");
    (stack, old)
}

/// Publishes a new image as `app:1` in the registry, while the host's
/// `app:1` still names `old`.
fn same_tag_update(fx: &Fixture, old: &str) {
    fx.publish("app", "1");
    assert_eq!(
        image_id(&fx.image("app", "1")).as_deref(),
        Some(old),
        "the host's tag must still name the old image"
    );
}

/// Points the service `app` of `stack` at `image`.
fn switch_image(fx: &Fixture, stack: &str, image: &str) {
    Fixture::service(&fx.path("stacks").join(stack), "app", image, "");
}

/// Checks that the container of `app` runs another image than `old`.
fn expect_replaced(stack: &str, old: &str) {
    assert_ne!(image_of(stack, "app"), old, "the container kept its image");
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_first_deploy_creates_the_network_and_removes_nothing() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let stack = fx.stack("first", &fx.image("app", "1"));
    let stderr = fx.up(&stack);
    assert!(!stderr.contains("removed image"), "{stderr}");
    let default_net = format!("{}_{stack}", fx.prefix);
    let inspected = docker(&[
        "network",
        "inspect",
        "--format",
        "{{index .Labels \"holo.managed\"}} {{index .Labels \"holo.stack\"}} {{.Internal}}",
        &default_net,
    ]);
    assert_eq!(inspected.trim(), format!("true {stack} false"));
    assert!(running(&container(&stack, "app")), "{stderr}");
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_new_image_under_the_same_tag_removes_the_old_one() {
    let fx = Fixture::new();
    let (stack, old) = deployed(&fx, "same-tag");
    same_tag_update(&fx, &old);
    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old);
    expect_line(&stderr, "removed 1 replaced image(s)");
    expect_image(&old, false, &stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_changed_tag_removes_the_old_image() {
    let fx = Fixture::new();
    let (stack, old) = deployed(&fx, "new-tag");
    fx.publish("app", "2");
    switch_image(&fx, &stack, &fx.image("app", "2"));
    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old);
    expect_line(&stderr, "removed 1 replaced image(s)");
    expect_image(&old, false, &stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn an_old_image_with_a_second_tag_is_kept() {
    let fx = Fixture::new();
    let (stack, old) = deployed(&fx, "two-tags");
    docker(&["tag", &old, &fx.image("app", "keep")]);
    fx.publish("app", "2");
    switch_image(&fx, &stack, &fx.image("app", "2"));
    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old);
    expect_line(&stderr, NONE_REMOVED);
    expect_image(&old, true, &stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_changed_digest_removes_the_old_image_only_on_the_classic_store() {
    let fx = Fixture::new();
    let pinned = |digest: &str| format!("{}/{}/app@{digest}", fx.registry, fx.prefix);
    let first = fx.publish("app", "1");
    let stack = fx.stack("digest", &pinned(&first));
    fx.up(&stack);
    let old = image_of(&stack, "app");
    let second = fx.publish("app", "2");
    switch_image(&fx, &stack, &pinned(&second));
    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old);
    // The containerd store lists the digest reference among the tags.
    match store() {
        Store::Classic => expect_line(&stderr, "removed 1 replaced image(s)"),
        Store::Containerd => expect_line(&stderr, NONE_REMOVED),
    }
    expect_image(&old, store() == Store::Containerd, &stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_service_scaled_to_zero_keeps_its_image() {
    let fx = Fixture::new();
    let (stack, old) = deployed(&fx, "scaled");
    let dir = fx.path("stacks").join(&stack);
    Fixture::service(&dir, "app", &fx.image("app", "1"), "    scale: 0\n");
    let stderr = fx.up(&stack);
    let left = docker(&[
        "ps",
        "-a",
        "-q",
        "--filter",
        &format!("label=com.docker.compose.project={stack}"),
    ]);
    assert_eq!(left.trim(), "", "{stderr}");
    expect_line(&stderr, NONE_REMOVED);
    expect_image(&old, true, &stderr);
}

/// Another container, made with `verb`, uses the old image; it must keep
/// the image and its state, and `up` must succeed.
fn another_container_keeps_the_old_image(verb: &[&str], runs: bool) {
    let fx = Fixture::new();
    let (stack, old) = deployed(&fx, "shared");
    let other = fx.other(verb, "other", &[&old]);
    same_tag_update(&fx, &old);
    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old);
    expect_line(&stderr, NONE_REMOVED);
    expect_image(&old, true, &stderr);
    assert_eq!(running(&other), runs, "{stderr}");
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_running_container_of_another_project_keeps_the_old_image() {
    another_container_keeps_the_old_image(&["run", "-d"], true);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_stopped_container_of_another_project_keeps_the_old_image() {
    another_container_keeps_the_old_image(&["create"], false);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn an_image_mount_on_the_host_keeps_every_image() {
    let fx = Fixture::new();
    let (stack, old) = deployed(&fx, "mounted");
    let mount = format!("type=image,source={BASE},destination=/mnt");
    fx.other(
        &["run", "-d"],
        "mount",
        &["--mount", &mount, BASE, "sleep", "86400"],
    );
    same_tag_update(&fx, &old);
    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old);
    expect_line(
        &stderr,
        "keeping the replaced images: a container on the host has an image mount",
    );
    expect_image(&old, true, &stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_local_build_that_moves_the_tag_still_removes_the_other_images() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    fx.publish("worker", "1");
    let dir = fx.stack_dir("stacks", "build");
    Fixture::service(&dir, "app", &fx.image("app", "1"), "");
    Fixture::service(&dir, "worker", &fx.image("worker", "1"), "");
    fx.add("config.toml", &dir);
    let stack = format!("{}-build", fx.prefix);
    fx.up(&stack);
    let (old_app, old_worker) = (image_of(&stack, "app"), image_of(&stack, "worker"));

    // The containerd store drops the old image as soon as the build moves
    // its tag, even while a container runs from it.
    fx.build(&fx.image("app", "1"));
    assert_eq!(
        exists(&old_app),
        store() == Store::Classic,
        "after the build\n{}",
        state()
    );
    docker(&["push", "--quiet", &fx.image("app", "1")]);
    fx.publish("worker", "1");

    let stderr = fx.up(&stack);
    expect_replaced(&stack, &old_app);
    let removed = match store() {
        Store::Classic => "removed 2 replaced image(s)",
        Store::Containerd => "removed 1 replaced image(s)",
    };
    expect_line(&stderr, removed);
    expect_image(&old_app, false, &stderr);
    expect_image(&old_worker, false, &stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_second_folder_of_the_same_project_is_refused() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let image = fx.image("app", "1");
    let (first, second) = (fx.stack_dir("a", "shared"), fx.stack_dir("b", "shared"));
    Fixture::service(&first, "app", &image, "");
    Fixture::service(&second, "app", &image, "");
    // Two holo users on one host: each registers one folder.
    fx.add("config.toml", &first);
    fx.configure("other.toml");
    fx.add("other.toml", &second);
    let stack = format!("{}-shared", fx.prefix);
    fx.up(&stack);
    let first = container(&stack, "app");

    let refused = fx.try_up_with("other.toml", &stack);
    assert!(!refused.ok, "{}", refused.stderr);
    expect_line(&refused.stderr, "also use the Compose project");
    assert_eq!(container(&stack, "app"), first, "{}", refused.stderr);
    assert!(running(&first), "{}", refused.stderr);
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn down_refuses_a_second_folder_whose_env_file_is_missing() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let image = fx.image("app", "1");
    let (first, second) = (fx.stack_dir("a", "envless"), fx.stack_dir("b", "envless"));
    Fixture::service(&first, "app", &image, "");
    // `config` fails on the missing file, but `down` does not.
    Fixture::service(&second, "app", &image, "    env_file: missing.env\n");
    fx.add("config.toml", &first);
    fx.configure("other.toml");
    fx.add("other.toml", &second);
    let stack = format!("{}-envless", fx.prefix);
    fx.up(&stack);
    let first = container(&stack, "app");

    let out = fx
        .holo("other.toml")
        .args(["-v", "docker", "down", &stack])
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(!out.status.success(), "{stderr}");
    expect_line(&stderr, "also use the Compose project");
    assert!(running(&first), "{stderr}\n{}", state());
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_moved_stack_folder_deploys() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let (from, to) = (fx.stack_dir("a", "moved"), fx.stack_dir("b", "moved"));
    Fixture::service(&from, "app", &fx.image("app", "1"), "");
    fx.add("config.toml", &from);
    let stack = format!("{}-moved", fx.prefix);
    fx.up(&stack);

    fx.holo("config.toml")
        .args(["stack", "rm", &stack])
        .assert()
        .success();
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::rename(&from, &to).unwrap();
    fx.add("config.toml", &to);
    let stderr = fx.up(&stack);
    assert!(running(&container(&stack, "app")), "{stderr}");
}

/// Whether `from_container` can open a TCP connection to `host:port`.
fn can_reach(from_container: &str, host: &str, port: u16) -> bool {
    let port = port.to_string();
    run(
        "docker",
        &["exec", from_container, "nc", "-z", "-w", "2", host, &port],
    )
    .status
    .success()
}

/// Comma-separated network names attached to container `id`.
fn container_networks(id: &str) -> Vec<String> {
    docker(&[
        "container",
        "inspect",
        "--format",
        "{{range $k, $_ := .NetworkSettings.Networks}}{{$k}}\n{{end}}",
        id,
    ])
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .map(str::to_owned)
    .collect()
}

const HTTP_LISTENER: &str = "    command: [\"httpd\", \"-f\", \"-p\", \"8080\"]\n";

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn isolated_stacks_cannot_reach_each_other() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let image = fx.image("app", "1");

    let dir_a = fx.stack_dir("stacks", "iso-a");
    Fixture::service(&dir_a, "svc-a", &image, HTTP_LISTENER);
    fx.add("config.toml", &dir_a);
    let stack_a = format!("{}-iso-a", fx.prefix);

    let dir_b = fx.stack_dir("stacks", "iso-b");
    Fixture::service(&dir_b, "svc-b", &image, "");
    fx.add("config.toml", &dir_b);
    let stack_b = format!("{}-iso-b", fx.prefix);

    fx.up(&stack_a);
    fx.up(&stack_b);

    let cid_a = container(&stack_a, "svc-a");
    let cid_b = container(&stack_b, "svc-b");
    assert_eq!(
        container_networks(&cid_a),
        vec![format!("{}_{stack_a}", fx.prefix)]
    );
    let project = docker(&[
        "network",
        "inspect",
        "--format",
        "{{index .Labels \"com.docker.compose.project\"}}",
        &format!("{}_{stack_a}", fx.prefix),
    ]);
    assert_eq!(project.trim(), stack_a);
    assert_eq!(
        container_networks(&cid_b),
        vec![format!("{}_{stack_b}", fx.prefix)]
    );
    assert!(!can_reach(&cid_b, "svc-a", 8080));
    let routes = docker(&["exec", &cid_a, "ip", "route"]);
    assert!(routes.contains("default via "), "{routes}");
}

fn assert_tunnel_network(stack: &str, net: &str) {
    let info = docker(&[
        "network",
        "inspect",
        "--format",
        "{{.Internal}} {{index .Labels \"holo.managed\"}} \
         {{index .Labels \"holo.ingress.network\"}} {{index .Labels \"holo.stack\"}} \
         {{index .Labels \"com.docker.compose.project\"}}",
        net,
    ]);
    assert_eq!(info.trim(), format!("true true tunnel {stack} {stack}"));
}

fn assert_attached_to(container_id: &str, expected: &[&str]) {
    let nets = container_networks(container_id);
    for net in expected {
        assert!(nets.iter().any(|n| n == net), "{container_id}: {nets:?}");
    }
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn per_stack_tunnel_networks_isolate_stacks_and_attach_controllers() {
    let fx = Fixture::new();
    fx.holo("config.toml")
        .args(["config", "set", "public_domain", "example.com"])
        .assert()
        .success();
    fx.publish("app", "1");
    let image = fx.image("app", "1");

    let running_ctrl = fx.other(
        &["run", "-d"],
        "ctrl-run",
        &["--label", "holo.ingress.controller=tunnel", &image],
    );
    let stopped_ctrl = fx.other(
        &["create"],
        "ctrl-stop",
        &["--label", "holo.ingress.controller=tunnel", &image],
    );
    // Shares the running controller's namespace, so Docker can't attach it.
    let shared_ns = format!("container:{running_ctrl}");
    fx.other(
        &["run", "-d"],
        "ctrl-shared",
        &[
            "--network",
            &shared_ns,
            "--label",
            "holo.ingress.controller=tunnel",
            &image,
        ],
    );

    let tunnel_svc = format!(
        "{HTTP_LISTENER}    labels:\n      holo.ingress: \"public\"\n      holo.port: \"8080\"\n"
    );
    let dir_a = fx.stack_dir("stacks", "tun-a");
    Fixture::service(&dir_a, "web-a", &image, &tunnel_svc);
    fx.add("config.toml", &dir_a);
    let stack_a = format!("{}-tun-a", fx.prefix);

    let dir_b = fx.stack_dir("stacks", "tun-b");
    Fixture::service(&dir_b, "web-b", &image, &tunnel_svc);
    fx.add("config.toml", &dir_b);
    let stack_b = format!("{}-tun-b", fx.prefix);

    let up_a = fx.up(&stack_a);
    assert!(!up_a.contains("could not attach"), "{up_a}");
    fx.up(&stack_b);

    let net_a = format!("{}-tunnel_{stack_a}", fx.prefix);
    let net_b = format!("{}-tunnel_{stack_b}", fx.prefix);
    assert_tunnel_network(&stack_a, &net_a);
    assert_tunnel_network(&stack_b, &net_b);

    assert!(!can_reach(&container(&stack_b, "web-b"), "web-a", 8080));
    assert!(!can_reach(&container(&stack_a, "web-a"), "web-b", 8080));

    assert_attached_to(&running_ctrl, &[&net_a, &net_b]);
    assert_attached_to(&stopped_ctrl, &[&net_a, &net_b]);
    assert!(can_reach(&running_ctrl, "web-a", 8080));
    assert!(can_reach(&running_ctrl, "web-b", 8080));

    // A controller stack deployed later discovers both per-stack tunnel networks.
    let dir_ctrl = fx.stack_dir("stacks", "tun-ctrl");
    Fixture::service(
        &dir_ctrl,
        "proxy",
        &image,
        "    labels:\n      holo.ingress.controller: \"tunnel\"\n",
    );
    fx.add("config.toml", &dir_ctrl);
    let stack_ctrl = format!("{}-tun-ctrl", fx.prefix);
    fx.up(&stack_ctrl);
    let proxy = container(&stack_ctrl, "proxy");
    assert_attached_to(&proxy, &[&net_a, &net_b]);
    assert!(can_reach(&proxy, "web-a", 8080));
    assert!(can_reach(&proxy, "web-b", 8080));

    assert_controller_kept_and_rejoined(&fx, &image, &tunnel_svc, &stack_ctrl, [&net_a, &net_b]);
}

/// A new routed stack attaches the controller of `stack_ctrl` live, the next
/// `up` of `stack_ctrl` keeps the same container, a recreated controller
/// joins every per-stack tunnel network again, and it leaves the network of
/// a stack that is no longer registered.
fn assert_controller_kept_and_rejoined(
    fx: &Fixture,
    image: &str,
    tunnel_svc: &str,
    stack_ctrl: &str,
    [net_a, net_b]: [&str; 2],
) {
    let proxy = container(stack_ctrl, "proxy");
    let dir_c = fx.stack_dir("stacks", "tun-c");
    Fixture::service(&dir_c, "web-c", image, tunnel_svc);
    fx.add("config.toml", &dir_c);
    let stack_c = format!("{}-tun-c", fx.prefix);
    fx.up(&stack_c);
    let net_c = format!("{}-tunnel_{stack_c}", fx.prefix);
    assert_attached_to(&proxy, &[net_a, net_b, &net_c]);
    fx.up(stack_ctrl);
    assert_eq!(container(stack_ctrl, "proxy"), proxy);
    assert!(can_reach(&proxy, "web-c", 8080));

    // A changed configuration makes Compose recreate the running controller
    // during `up`, after holo attached the old container.
    Fixture::service(
        &fx.stack_dir("stacks", "tun-ctrl"),
        "proxy",
        image,
        "    labels:\n      holo.ingress.controller: \"tunnel\"\n    environment:\n      \
         REVISION: \"2\"\n",
    );
    fx.up(stack_ctrl);
    let recreated = container(stack_ctrl, "proxy");
    assert_ne!(recreated, proxy);
    assert_attached_to(&recreated, &[net_a, net_b, &net_c]);
    assert_controller_leaves_unregistered(fx, stack_ctrl, &stack_c, &net_c, [net_a, net_b]);
}

/// Once `stack_c` is unregistered, the next `up` of `stack_ctrl` detaches the
/// same controller container from `net_c` and keeps its other networks.
fn assert_controller_leaves_unregistered(
    fx: &Fixture,
    stack_ctrl: &str,
    stack_c: &str,
    net_c: &str,
    kept: [&str; 2],
) {
    let proxy = container(stack_ctrl, "proxy");
    fx.holo("config.toml")
        .args(["stack", "rm", stack_c])
        .assert()
        .success();
    fx.up(stack_ctrl);
    assert_eq!(container(stack_ctrl, "proxy"), proxy);
    assert_attached_to(&proxy, &kept);
    let nets = container_networks(&proxy);
    assert!(!nets.iter().any(|n| n == net_c), "{nets:?}");
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn holo_networks_links_two_cross_stack_services_without_exposing_siblings() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let image = fx.image("app", "1");

    let dir_a = fx.stack_dir("stacks", "lnk-a");
    Fixture::service(
        &dir_a,
        "db",
        &image,
        &format!("{HTTP_LISTENER}    labels:\n      holo.networks: \"shared\"\n"),
    );
    Fixture::service(&dir_a, "sibling-a", &image, HTTP_LISTENER);
    fx.add("config.toml", &dir_a);
    let stack_a = format!("{}-lnk-a", fx.prefix);

    let dir_b = fx.stack_dir("stacks", "lnk-b");
    Fixture::service(
        &dir_b,
        "client",
        &image,
        "    labels:\n      holo.networks: \"shared\"\n",
    );
    Fixture::service(&dir_b, "sibling-b", &image, "");
    fx.add("config.toml", &dir_b);
    let stack_b = format!("{}-lnk-b", fx.prefix);

    fx.up(&stack_a);
    fx.up(&stack_b);

    let link_net = format!("{}_link_shared", fx.prefix);
    let info = docker(&[
        "network",
        "inspect",
        "--format",
        "{{.Internal}} {{index .Labels \"holo.managed\"}} {{index .Labels \"holo.link\"}}",
        &link_net,
    ]);
    assert_eq!(info.trim(), "true true shared");

    let client = container(&stack_b, "client");
    let sibling_b = container(&stack_b, "sibling-b");
    assert!(can_reach(&client, "db", 8080));
    assert!(!can_reach(&client, "sibling-a", 8080));
    assert!(!can_reach(&sibling_b, "db", 8080));
    // Outbound internet route stays on the non-internal stack default network.
    let routes = docker(&["exec", &client, "ip", "route"]);
    assert!(routes.contains("default via "), "{routes}");
}

/// Runs `holo docker down <stack>`, which must succeed, and returns its
/// stderr.
fn down(fx: &Fixture, stack: &str) -> String {
    let out = fx
        .holo("config.toml")
        .args(["-v", "docker", "down", stack])
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "down failed:\n{stderr}\n{}", state());
    stderr
}

fn network_exists(name: &str) -> bool {
    docker_lenient(&["network", "ls", "--format", "{{.Name}}"])
        .lines()
        .any(|line| line == name)
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn a_link_network_stays_while_a_stopped_container_uses_it() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let image = fx.image("app", "1");
    let linked = format!("{HTTP_LISTENER}    labels:\n      holo.networks: \"gone\"\n");
    let mut stacks = Vec::new();
    for (name, service) in [("gone-a", "db"), ("gone-b", "client")] {
        let dir = fx.stack_dir("stacks", name);
        Fixture::service(&dir, service, &image, &linked);
        fx.add("config.toml", &dir);
        let stack = format!("{}-{name}", fx.prefix);
        fx.up(&stack);
        stacks.push(stack);
    }
    let link_net = format!("{}_link_gone", fx.prefix);
    assert!(network_exists(&link_net));

    // Docker keeps no endpoint for a stopped container, but `docker start`
    // still needs its network.
    docker(&["stop", &container(&stacks[1], "client")]);
    down(&fx, &stacks[0]);
    assert!(network_exists(&link_net), "{}", state());

    let stderr = down(&fx, &stacks[1]);
    expect_line(
        &stderr,
        &format!("removing unused docker network {link_net}"),
    );
    assert!(!network_exists(&link_net), "{}", state());
}

#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn stopped_container_from_prior_network_migrates_to_per_stack_network() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let stack = fx.stack("mig", &fx.image("app", "1"));
    let prior_prefix = format!("{}-old", fx.prefix);
    let out = fx
        .holo("config.toml")
        .env("HOLO_DOCKER_NETWORK", &prior_prefix)
        .args(["-v", "docker", "up", &stack])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let old_cid = container(&stack, "app");
    let prior_net = format!("{prior_prefix}_{stack}");
    assert_eq!(container_networks(&old_cid), vec![prior_net.clone()]);
    docker(&["stop", &old_cid]);
    assert!(!running(&old_cid));

    fx.up(&stack);
    let new_cid = container(&stack, "app");
    assert!(running(&new_cid));
    let nets = container_networks(&new_cid);
    assert_eq!(nets, vec![format!("{}_{stack}", fx.prefix)]);
    assert!(!nets.contains(&prior_net), "{nets:?}");
}

/// A host upgraded from the shared layout: the running container moves to
/// its stack's network on a plain `up`.
#[test]
#[ignore = "changes Docker on this host; run `mise run test:docker`"]
fn running_container_from_prior_network_moves_to_per_stack_network() {
    let fx = Fixture::new();
    fx.publish("app", "1");
    let stack = fx.stack("mig-run", &fx.image("app", "1"));
    let prior_prefix = format!("{}-old", fx.prefix);
    let out = fx
        .holo("config.toml")
        .env("HOLO_DOCKER_NETWORK", &prior_prefix)
        .args(["-v", "docker", "up", &stack])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let prior_net = format!("{prior_prefix}_{stack}");
    assert_eq!(
        container_networks(&container(&stack, "app")),
        vec![prior_net]
    );

    fx.up(&stack);
    let cid = container(&stack, "app");
    assert!(running(&cid));
    assert_eq!(
        container_networks(&cid),
        vec![format!("{}_{stack}", fx.prefix)]
    );
}

// ---------------------------------------------------------------- templates

/// A template that uses each form that the access list reads. Compose prints
/// them in different ways.
#[cfg(debug_assertions)]
const MEDIA: &str = r#"services:
  [[ name ]]:
    image: "example/media:1"
    user: "1000:1000"
[% if expose == "lan" %]
    ports:
      - "127.0.0.1:32400:32400"
      - target: 1900
        published: "${DLNA_PORT:-1900}"
        protocol: udp
    devices: ["/dev/dri:/dev/dri"]
    network_mode: host
    privileged: ${DEBUG:-false}
[% else %]
    labels:
      caddy.reverse_proxy: "{{upstreams 32400}}"
[% endif %]
    environment:
      SECRET: "${APP_SECRET:?run holo env set APP_SECRET}"
    env_file: missing.env
    volumes:
      - "${HOLO_DATA_DIR}/[[ name ]]:/config"
      - "${MEDIA_DIR:?run holo env set MEDIA_DIR}:/media:ro"
      - "$MEDIA_DIR:/write"
      - "~/data:/data"
      - "cache:/cache"
      - type: bind
        source: ${HOLO_DATA_DIR}/../other
        target: /other
  [[ name ]]-proxy:
    image: "example/proxy:1"
    profiles: ["debug"]
    volumes: ["/var/run/docker.sock:/var/run/docker.sock:ro"]
volumes:
  cache: {}
"#;

#[cfg(debug_assertions)]
const MEDIA_TOML: &str = r#"description = "Media"

[[questions]]
name = "expose"
ask = "How do you want to reach it?"
type = "choice"
choices = [{ value = "lan" }, { value = "caddy" }]
"#;

/// `holo` with the real `docker`, for commands that only run `docker compose
/// config`. That changes nothing, so these tests do not need
/// `HOLO_TEST_REAL_DOCKER`.
#[cfg(debug_assertions)]
struct Templates {
    sandbox: common::Sandbox,
    github: common::github::Github,
}

#[cfg(debug_assertions)]
impl Templates {
    fn new() -> Self {
        let sandbox = common::Sandbox::new();
        sandbox.write("broken.env", "APP_SECRET=\"s3cret\n");
        Self {
            sandbox,
            github: common::github::Github::new(),
        }
    }

    /// Runs holo. Returns whether it succeeded, and its stderr.
    fn holo(&self, args: &[&str]) -> (bool, String) {
        let out = self
            .sandbox
            .std_holo(&[])
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("HOLO_GITHUB_API", self.github.api.base())
            .env("HOLO_STACKS_DIR", self.sandbox.path("stacks"))
            .env("APP_SECRET", "s3cret")
            // Compose quotes this broken file in an error if it reads it.
            .env("COMPOSE_ENV_FILES", self.sandbox.path("broken.env"))
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(!stderr.contains("s3cret"), "{stderr}");
        (out.status.success(), stderr)
    }

    fn ok(&self, args: &[&str]) -> String {
        let (success, stderr) = self.holo(args);
        assert!(success, "{stderr}");
        stderr
    }

    fn fails(&self, args: &[&str]) -> String {
        let (success, stderr) = self.holo(args);
        assert!(!success, "{stderr}");
        stderr
    }
}

/// The access that [`MEDIA`] asks for when it is called `name`.
#[cfg(debug_assertions)]
fn media_access(name: &str) -> Vec<String> {
    let lan = [
        "publishes port 127.0.0.1:32400:32400",
        "publishes port ${DLNA_PORT:-1900}:1900/udp",
        "uses device /dev/dri",
    ];
    let mounts = [
        "mounts ${MEDIA_DIR:?run holo env set MEDIA_DIR} (read-only)",
        "mounts $MEDIA_DIR",
        "mounts ~/data",
        "mounts ${HOLO_DATA_DIR}/../other",
    ];
    let host = [
        "runs privileged when ${DEBUG:-false} is true",
        "uses the host's network",
    ];
    let main = if name == "lan" {
        [&lan[..], &mounts, &host].concat()
    } else {
        mounts.to_vec()
    };
    let proxy = [
        "gets the Docker socket (/var/run/docker.sock), which can control the host",
        "sets no user, so the image chooses it, often root",
    ];
    main.iter()
        .map(|access| format!("{name}: {access}"))
        .chain(proxy.iter().map(|access| format!("{name}-proxy: {access}")))
        .collect()
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "needs a real `docker compose`; run `mise run test:docker`"]
fn compose_reads_a_repository_template_for_each_answer() {
    let fx = Templates::new();
    fx.github.publish_templates(
        "l3uddz/holo-templates",
        "v1.0.0",
        &[
            ("media/compose.yml", MEDIA.as_bytes()),
            ("media/template.toml", MEDIA_TOML.as_bytes()),
            (
                "wrong/compose.yml",
                b"services:\n  [[ name ]]:\n    picture: x\n",
            ),
            ("wrong/template.toml", b"description = 'Wrong'\n"),
        ],
        common::github::Sums::Good,
    );
    fx.ok(&["stack", "new", "apps"]);
    for name in ["lan", "caddy"] {
        let (target, set) = (format!("apps/{name}"), format!("expose={name}"));
        let stderr = fx.ok(&[
            "docker",
            "new",
            &target,
            "--template",
            "media",
            "--set",
            &set,
        ]);
        let access: Vec<_> = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .collect();
        assert_eq!(access, media_access(name), "{stderr}");
    }
    let caddy = fx.sandbox.read("stacks/apps/caddy/compose.yml");
    expect_line(&caddy, "caddy.reverse_proxy: \"{{upstreams 32400}}\"");

    // The helper of `lan` is a name in use now.
    let stderr = fx.fails(&["docker", "new", "apps/lan-proxy", "--image", "nginx"]);
    expect_line(&stderr, "service name lan-proxy is taken");

    let stderr = fx.fails(&["docker", "new", "apps/wrong", "--template", "wrong"]);
    expect_line(&stderr, "compose.yml: services.wrong");
    expect_line(&stderr, "picture");
    assert!(!fx.sandbox.path("stacks/apps/wrong").exists());
}

#[cfg(debug_assertions)]
#[test]
#[ignore = "needs a real `docker compose`; run `mise run test:docker`"]
fn compose_checks_a_folder_of_templates() {
    let fx = Templates::new();
    fx.sandbox.write("folder/media/compose.yml", MEDIA);
    fx.sandbox.write("folder/media/template.toml", MEDIA_TOML);
    let folder = fx.sandbox.path("folder");
    let check = ["docker", "templates", "check", folder.to_str().unwrap()];
    expect_line(&fx.ok(&check), "template media is valid");

    fx.sandbox.write(
        "folder/media/compose.yml",
        "services:\n  [[ name ]]:\n    extends:\n      file: https://example.com/app.git\n      service: app\n",
    );
    expect_line(&fx.fails(&check), "compose.yml uses `extends`");

    // Quoted top-level `include` is refused before invoking Compose.
    let env = fx.sandbox.path("broken.env");
    let include = format!(
        "\"include\":\n  - path: other.yml\n    env_file: {}\n{MEDIA}",
        env.display()
    );
    fx.sandbox.write("folder/media/compose.yml", &include);
    expect_line(&fx.fails(&check), "compose.yml uses `include`");

    // `fails` checks that Compose's real env_file error is redacted (`holo hides
    // the rest`) and never leaks the secret from `broken.env`.
    fx.ok(&["stack", "new", "envcheck"]);
    fx.sandbox.write(
        "stacks/envcheck/web/compose.yml",
        &format!(
            "services:\n  web:\n    image: example/web:1\n    env_file: {}\n",
            env.display()
        ),
    );
    expect_line(
        &fx.fails(&["docker", "config", "envcheck"]),
        "holo hides the rest",
    );

    let broken = MEDIA.replace("    privileged:", "    privilege:");
    fx.sandbox.write("folder/media/compose.yml", &broken);
    let stderr = fx.fails(&check);
    expect_line(&stderr, "with expose=lan: ");
    expect_line(&stderr, "compose.yml: services.media");
    assert!(!stderr.contains("expose=caddy"), "{stderr}");
}

fn holo_static_bin() -> PathBuf {
    std::env::var_os("HOLO_TEST_STATIC_BIN")
        .filter(|value| !value.is_empty())
        .map_or_else(
            || PathBuf::from(assert_cmd::cargo::cargo_bin!("holo")),
            PathBuf::from,
        )
}

fn static_holo(fx: &Fixture, config: &str) -> Command {
    let mut paths: Vec<PathBuf> = Vec::new();
    for bin in [restic_bin_path(), rclone_bin_path()] {
        if let Some(dir) = bin.parent().filter(|p| !p.as_os_str().is_empty()) {
            paths.push(dir.to_path_buf());
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    let joined_path = std::env::join_paths(&paths).unwrap();
    let mut cmd = Command::new(holo_static_bin());
    cmd.current_dir(fx.tmp.path())
        .env_clear()
        .env("PATH", joined_path)
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("HOLO_CONFIG", fx.path(config))
        .env("XDG_DATA_HOME", fx.path("data"))
        .env("XDG_STATE_HOME", fx.path("state"))
        .env("XDG_CACHE_HOME", fx.path("cache"));
    for key in ["MISE_DATA_DIR", "MISE_CONFIG_DIR", "MISE_CACHE_DIR"] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd
}

fn restic_bin_path() -> PathBuf {
    if let Some(path) = std::env::var_os("HOLO_TEST_RESTIC_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    let out = Process::new("mise").args(["which", "restic"]).output();
    if let Ok(out) = out
        && out.status.success()
    {
        let resolved = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !resolved.is_empty() {
            return PathBuf::from(resolved);
        }
    }
    PathBuf::from("restic")
}

fn rclone_bin_path() -> PathBuf {
    if let Some(path) = std::env::var_os("HOLO_TEST_RCLONE_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    let out = Process::new("mise").args(["which", "rclone"]).output();
    if let Ok(out) = out
        && out.status.success()
    {
        let resolved = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !resolved.is_empty() {
            return PathBuf::from(resolved);
        }
    }
    PathBuf::from("rclone")
}

/// Ensures root-owned test files inside a `TempDir` are chowned back to the
/// host user on drop so temporary directories remove cleanly.
struct RootCleanupGuard {
    prefix: String,
    dir: PathBuf,
}

impl Drop for RootCleanupGuard {
    fn drop(&mut self) {
        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();
        let name = format!("{}-cleanup", self.prefix);
        let mount = format!("{}:/work", self.dir.display());
        let owner = format!("{uid}:{gid}");
        docker_lenient(&[
            "run", "--rm", "--name", &name, "-v", &mount, BASE, "chown", "-R", &owner, "/work",
        ]);
    }
}

/// Compiles a tiny static C helper with `x86_64-linux-musl-gcc` to set a real
/// `security.capability` v2 xattr (`CAP_NET_BIND_SERVICE` effective+permitted)
/// inside a root container without requiring `setcap` in busybox.
fn compile_setcap_helper(dir: &Path) -> PathBuf {
    let src = dir.join("setcap_helper.c");
    let bin = dir.join("setcap_helper");
    fs::write(
        &src,
        r#"#include <stdint.h>
#include <stdio.h>
#include <sys/xattr.h>
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    uint32_t data[5] = { 0x02000001u, 1u << 10, 0u, 0u, 0u };
    if (lsetxattr(argv[1], "security.capability", data, sizeof(data), 0) != 0) {
        perror("lsetxattr");
        return 1;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let out = Process::new("x86_64-linux-musl-gcc")
        .args(["-static", "-O2", "-o"])
        .arg(&bin)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "compile setcap_helper: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    bin
}

/// Builds a valid Linux v2 `system.posix_acl_access` binary payload:
/// `u::rwx, u:12345:r-x, g::r-x, m::r-x, o::---`.
fn sample_posix_acl_v2() -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + 5 * 8);
    buf.extend_from_slice(&2u32.to_le_bytes()); // POSIX_ACL_XATTR_VERSION
    for (tag, perm, id) in [
        (0x01u16, 7u16, u32::MAX),  // ACL_USER_OBJ rwx
        (0x02u16, 5u16, 12_345u32), // ACL_USER 12345 r-x
        (0x04u16, 5u16, u32::MAX),  // ACL_GROUP_OBJ r-x
        (0x10u16, 5u16, u32::MAX),  // ACL_MASK r-x
        (0x20u16, 0u16, u32::MAX),  // ACL_OTHER ---
    ] {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&perm.to_le_bytes());
        buf.extend_from_slice(&id.to_le_bytes());
    }
    buf
}

fn read_xattr_bytes(path: &Path, name: &str) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 256];
    match rustix::fs::lgetxattr(path, name, &mut buf) {
        Ok(len) => {
            buf.truncate(len);
            Some(buf)
        }
        Err(_) => None,
    }
}

fn assert_tree_owned_by(root: &Path, owner: (u32, u32)) {
    use std::os::unix::fs::MetadataExt as _;
    let mut stack = vec![root.to_path_buf()];
    let mut count = 0usize;
    while let Some(path) = stack.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        assert_eq!(
            (meta.uid(), meta.gid()),
            owner,
            "unexpected owner on {}",
            path.display()
        );
        count += 1;
        if meta.is_dir() {
            for entry in fs::read_dir(&path).unwrap() {
                stack.push(entry.unwrap().path());
            }
        }
    }
    assert!(count > 0, "expected files under {}", root.display());
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if path.exists() {
            return true;
        }
        sleep(Duration::from_millis(50));
    }
    false
}

fn wait_for_non_empty_dir(dir: &Path, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if fs::read_dir(dir).is_ok_and(|mut it| it.next().is_some()) {
            return true;
        }
        sleep(Duration::from_millis(50));
    }
    false
}

fn assert_real_nocow(path: &Path, expected: bool) {
    use std::os::fd::AsFd as _;
    let file = fs::File::open(path).unwrap();
    let actual = holo_sys::btrfs::has_nocow(file.as_fd()).unwrap();
    assert_eq!(actual, expected, "+C mismatch on {}", path.display());
}

fn verify_two_ioctl_over_compr_and_nocomp(btrfs_work: &Path) {
    use rustix::fs::{IFlags, ioctl_getflags, ioctl_setflags};
    use std::os::fd::AsFd as _;

    for (name, extra_flag) in [
        ("with-compr", IFlags::COMPRESSED),
        (
            "with-nocomp",
            IFlags::from_bits_retain(holo_sys::btrfs::FS_NOCOMP_FL),
        ),
    ] {
        let dir = btrfs_work.join(name);
        fs::create_dir(&dir).unwrap();
        let file = fs::File::open(&dir).unwrap();
        let old = ioctl_getflags(file.as_fd()).unwrap();
        ioctl_setflags(file.as_fd(), old | extra_flag).unwrap();
        assert!(holo_sys::btrfs::set_nocow(file.as_fd()).unwrap());
        assert_real_nocow(&dir, true);
    }
}

fn verify_migrate_compressed_tree_on_btrfs(fx: &Fixture, stack: &str, data: &Path) {
    use rustix::fs::{IFlags, XattrFlags, ioctl_getflags, lsetxattr};
    use std::os::fd::AsFd as _;

    let db_dir = data.join("app/config/Databases");
    let db_file = db_dir.join("library.db");
    fs::remove_dir_all(&db_dir).unwrap();
    fs::create_dir_all(&db_dir).unwrap();
    // Apply btrfs.compression=zstd (which also sets +c / FS_COMPR_FL) so
    // migration exercises both two-ioctl flag clearing and skipping btrfs.*
    // xattrs (no EINVAL).
    lsetxattr(&db_dir, "btrfs.compression", b"zstd", XattrFlags::empty()).unwrap();
    let fd = fs::File::open(&db_dir).unwrap();
    assert!(
        ioctl_getflags(fd.as_fd())
            .unwrap()
            .contains(IFlags::COMPRESSED),
        "btrfs.compression should set FS_COMPR_FL on {}",
        db_dir.display()
    );
    let payload = vec![b'x'; 64 * 1024];
    fs::write(&db_file, &payload).unwrap();
    assert_real_nocow(&db_file, false);

    let out = static_holo(fx, "config.toml")
        .args(["system", "btrfs", "nocow", &format!("{stack}/app")])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "nocow migrate failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_real_nocow(&db_dir, true);
    assert_real_nocow(&db_file, true);
    assert_eq!(fs::read(&db_file).unwrap(), payload);
}

fn verify_restore_compressed_archive_on_btrfs(fx: &Fixture, data: &Path, backups: &Path) {
    use rustix::fs::{IFlags, XattrFlags, ioctl_getflags, lsetxattr};
    use std::os::fd::AsFd as _;

    // Replace Databases with a compressed +c / btrfs.compression tree, back it
    // up, overwrite the live file, and restore: restored Databases & library.db
    // must have +C without EINVAL on btrfs.compression xattr.
    let db_dir = data.join("app/config/Databases");
    let db_file = db_dir.join("library.db");
    fs::remove_dir_all(&db_dir).unwrap();
    fs::create_dir_all(&db_dir).unwrap();
    lsetxattr(&db_dir, "btrfs.compression", b"zstd", XattrFlags::empty()).unwrap();
    let fd = fs::File::open(&db_dir).unwrap();
    assert!(
        ioctl_getflags(fd.as_fd())
            .unwrap()
            .contains(IFlags::COMPRESSED),
        "btrfs.compression should set FS_COMPR_FL on {}",
        db_dir.display()
    );
    fs::write(&db_file, b"restored-db-payload").unwrap();

    let backup = static_holo(fx, "config.toml")
        .env("HOLO_BACKUP_DIR", backups)
        .env("RESTIC_PASSWORD", "btrfs-real-docker-test-password")
        .args(["backup", "create"])
        .output()
        .unwrap();
    assert!(
        backup.status.success(),
        "backup create failed:\n{}",
        String::from_utf8_lossy(&backup.stderr)
    );

    fs::write(&db_file, b"stale-before-restore").unwrap();
    let restore = static_holo(fx, "config.toml")
        .env("HOLO_BACKUP_DIR", backups)
        .env("RESTIC_PASSWORD", "btrfs-real-docker-test-password")
        .args(["restore", "latest", "app", "--discard-old"])
        .output()
        .unwrap();
    assert!(
        restore.status.success(),
        "restore failed:\n{}",
        String::from_utf8_lossy(&restore.stderr)
    );
    assert_real_nocow(&db_dir, true);
    assert_real_nocow(&db_file, true);
    assert_eq!(fs::read(&db_file).unwrap(), b"restored-db-payload");
}

/// Exercises real btrfs `set_nocow`, `holo docker up`, `holo system btrfs
/// nocow`, `holo backup create`, and `holo restore`.
///
/// Requires a dedicated/idle Docker daemon (as in `docker.yml`) because the
/// backup, restore, and migration entry points sweep any running
/// `holo.helper=1` container and import `holo-helper:empty`.
#[test]
#[ignore = "needs a real Docker daemon and HOLO_TEST_REAL_BTRFS_DIR; run `mise run test:docker`"]
fn real_btrfs_nocow_deploy_migrate_and_restore_contract() {
    let fx = Fixture::new();
    let btrfs_root = std::env::var("HOLO_TEST_REAL_BTRFS_DIR").unwrap_or_default();
    assert!(
        !btrfs_root.is_empty(),
        "HOLO_TEST_REAL_BTRFS_DIR must be set to a mounted btrfs directory when \
         running real_btrfs_nocow_deploy_migrate_and_restore_contract"
    );
    assert!(
        docker(&["ps", "-q", "--filter", "label=holo.helper=1"])
            .trim()
            .is_empty(),
        "refusing to run real_btrfs_nocow_deploy_migrate_and_restore_contract while \
         holo.helper=1 containers are running; run against a dedicated Docker daemon"
    );
    let btrfs_work = tempfile::Builder::new()
        .prefix(&format!("{}-", fx.prefix))
        .tempdir_in(&btrfs_root)
        .unwrap();
    let data = btrfs_work.path().join("appdata");
    // Keep backups outside `fx.tmp`, which holds `config.toml`, because
    // `holo backup create` refuses a backup directory inside the config dir.
    let backups_tmp = TempDir::new().unwrap();
    let backups = backups_tmp.path().join("backups");
    fs::create_dir_all(&data).unwrap();
    fx.holo("config.toml")
        .args(["config", "set", "data_dir", data.to_str().unwrap()])
        .assert()
        .success();

    // 1. Real two-ioctl set_nocow clearing +c and +m on btrfs.
    verify_two_ioctl_over_compr_and_nocomp(btrfs_work.path());

    // 2. Fresh deploy on btrfs creates Databases with +C and inherits +C on new files.
    let image = fx.image("btrfs-app", "v1");
    fx.publish("btrfs-app", "v1");
    let stack_dir = fx.stack_dir("stacks", "btrfs");
    Fixture::service(
        &stack_dir,
        "app",
        &image,
        "    labels:\n      holo.btrfs.nocow: /config/Databases\n    volumes:\n      - ${HOLO_DATA_DIR}/app/config:/config\n",
    );
    fx.add("config.toml", &stack_dir);
    let stack = format!("{}-btrfs", fx.prefix);
    fx.up(&stack);

    let db_dir = data.join("app/config/Databases");
    assert_real_nocow(&db_dir, true);
    assert_real_nocow(&data.join("app/config"), false);
    let fresh_file = db_dir.join("fresh.db");
    fs::write(&fresh_file, "inherited").unwrap();
    assert_real_nocow(&fresh_file, true);

    // 3. Migrate a +c / btrfs.compression tree through real holo-helper:empty.
    verify_migrate_compressed_tree_on_btrfs(&fx, &stack, &data);

    // 4. Backup & restore a +c / btrfs.compression tree onto real btrfs with +C.
    verify_restore_compressed_archive_on_btrfs(&fx, &data, &backups);
}

fn seed_real_restic_app_tree(
    fx: &Fixture,
    app_dir: &Path,
    owner: (u32, u32),
) -> (Vec<u8>, Vec<u8>) {
    use rustix::fs::XattrFlags;

    fs::create_dir_all(app_dir.join("cache")).unwrap();
    fs::create_dir_all(app_dir.join("slashless")).unwrap();
    fs::create_dir_all(app_dir.join("nested")).unwrap();
    fs::write(app_dir.join("keep.txt"), b"keep-me").unwrap();
    fs::write(app_dir.join("cache/drop.txt"), b"drop-cache").unwrap();
    fs::write(app_dir.join("slashless/drop.txt"), b"drop-slashless").unwrap();
    fs::write(app_dir.join("ephemeral.tmp"), b"drop-tmp").unwrap();
    fs::write(app_dir.join("lit$var.log"), b"drop-dollar").unwrap();
    fs::write(app_dir.join("trail "), b"drop-trailing-space").unwrap();
    fs::write(app_dir.join("trail"), b"keep-unspaced").unwrap();
    fs::write(app_dir.join("nested/inside.txt"), b"nested-data").unwrap();
    fs::write(app_dir.join("cap-bin"), b"cap-payload").unwrap();

    // Set real POSIX ACL on the app root directory.
    let acl = sample_posix_acl_v2();
    rustix::fs::lsetxattr(
        app_dir,
        "system.posix_acl_access",
        &acl,
        XattrFlags::empty(),
    )
    .unwrap();
    let expected_acl = read_xattr_bytes(app_dir, "system.posix_acl_access").unwrap();

    // Use a short-lived root busybox container to create root-only 0600 data,
    // a char device node, a custom-owned file with `security.capability`, and
    // mode `2750` on the app root.
    let setcap_bin = compile_setcap_helper(fx.tmp.path());
    let setup_name = format!("{}-seed", fx.prefix);
    let script = format!(
        "set -eu; \
         printf 'root-secret' > /app/root-only.txt; \
         chown 0:0 /app/root-only.txt; \
         chmod 0600 /app/root-only.txt; \
         mknod /app/dev-null c 1 3; \
         chown 23456:23456 /app/cap-bin; \
         chmod 0755 /app/cap-bin; \
         /usr/local/bin/setcap_helper /app/cap-bin; \
         chown {}:{} /app; \
         chmod 2750 /app",
        owner.0, owner.1
    );
    docker(&[
        "run",
        "--rm",
        "--name",
        &setup_name,
        "--cap-add",
        "SETFCAP",
        "-v",
        &format!("{}:/app", app_dir.display()),
        "-v",
        &format!("{}:/usr/local/bin/setcap_helper:ro", setcap_bin.display()),
        BASE,
        "sh",
        "-c",
        &script,
    ]);
    let expected_cap = read_xattr_bytes(&app_dir.join("cap-bin"), "security.capability").unwrap();
    (expected_acl, expected_cap)
}

fn assert_restored_exclusions_and_root_metadata(app_dir: &Path, expected_acl: &[u8]) {
    use std::os::unix::fs::MetadataExt as _;

    let root_meta = fs::symlink_metadata(app_dir).unwrap();
    assert_eq!(
        (
            root_meta.mode() & 0o7777,
            read_xattr_bytes(app_dir, "system.posix_acl_access").as_deref(),
            fs::read(app_dir.join("keep.txt")).unwrap(),
            fs::read(app_dir.join("trail")).unwrap(),
            fs::read(app_dir.join("nested/inside.txt")).unwrap(),
        ),
        (
            0o2750,
            Some(expected_acl),
            b"keep-me".to_vec(),
            b"keep-unspaced".to_vec(),
            b"nested-data".to_vec(),
        )
    );
    assert_eq!(
        (
            app_dir.join("cache").is_dir(),
            app_dir.join("cache/drop.txt").exists(),
            app_dir.join("slashless").is_dir(),
            app_dir.join("slashless/drop.txt").exists(),
        ),
        (true, false, true, false)
    );
    for excluded in ["ephemeral.tmp", "lit$var.log", "trail ", "dev-null"] {
        assert!(
            !app_dir.join(excluded).exists(),
            "{excluded} should not be restored"
        );
    }
}

fn verify_restored_tree_and_remap(
    fx: &Fixture,
    app_dir: &Path,
    expected_acl: &[u8],
    expected_cap: &[u8],
    expected_owner: (u32, u32),
) {
    use std::os::unix::fs::MetadataExt as _;

    assert_restored_exclusions_and_root_metadata(app_dir, expected_acl);

    // Root-only file was backed up via ambient CAP_DAC_READ_SEARCH and stayed root-owned.
    let inspect_name = format!("{}-check-root", fx.prefix);
    let root_info = docker(&[
        "run",
        "--rm",
        "--name",
        &inspect_name,
        "-v",
        &format!("{}:/app:ro", app_dir.display()),
        BASE,
        "sh",
        "-c",
        "printf '%s|' \"$(stat -c '%u:%g:%a' /app/root-only.txt)\"; cat /app/root-only.txt",
    ]);
    assert_eq!(root_info, "0:0:600|root-secret");

    // Remapped file got new UID/GID while keeping `security.capability` and mode.
    let cap_meta = fs::symlink_metadata(app_dir.join("cap-bin")).unwrap();
    assert_eq!(
        (
            (cap_meta.uid(), cap_meta.gid()),
            cap_meta.mode() & 0o7777,
            read_xattr_bytes(&app_dir.join("cap-bin"), "security.capability").as_deref(),
        ),
        (expected_owner, 0o755, Some(expected_cap))
    );
}

struct ChildGuard(Option<std::process::Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn verify_sigint_releases_remote_lock(
    fx: &Fixture,
    work_dir: &Path,
    rclone_conf: &Path,
    remote_store: &Path,
    app_dir: &Path,
    password: &str,
) {
    use rustix::process::{Pid, Signal, kill_process};

    // Write a 3 MiB pseudo-random incompressible file and throttle rclone so
    // the direct-to-remote backup holds a real remote lock long enough for SIGINT.
    let mut rng = 0x9e37_79b9_7f4a_7c15_u64;
    let payload: Vec<u8> = (0..3 * 1024 * 1024)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng & 0xff) as u8
        })
        .collect();
    fs::write(app_dir.join("random-sigint.bin"), &payload).unwrap();

    let slow_bin = work_dir.join("slow-bin");
    let marker = work_dir.join("bridge-started");
    let real_rclone = rclone_bin_path();
    let real_restic = restic_bin_path();
    common::write_executable(
        &slow_bin.join("rclone"),
        format!(
            "#!/bin/sh\ntouch \"{}\"\nexec \"{}\" --bwlimit 64K \"$@\"\n",
            marker.display(),
            real_rclone.display()
        ),
    );
    let path_env = format!(
        "{}:{}:{}",
        slow_bin.display(),
        real_restic.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let mut child = ChildGuard(Some(
        Process::new(holo_static_bin())
            .current_dir(fx.tmp.path())
            .env_clear()
            .env("PATH", &path_env)
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("HOLO_CONFIG", fx.path("config.toml"))
            .env("XDG_DATA_HOME", fx.path("data"))
            .env("XDG_STATE_HOME", fx.path("state"))
            .env("XDG_CACHE_HOME", fx.path("cache"))
            .env("RCLONE_CONFIG", rclone_conf)
            .env("RESTIC_PASSWORD", password)
            .args(["backup", "create"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ));

    let locks_dir = remote_store.join("testhost/repo/locks");
    assert!(
        wait_for_file(&marker, Duration::from_secs(20)),
        "rclone bridge did not start"
    );
    assert!(
        wait_for_non_empty_dir(&locks_dir, Duration::from_secs(20)),
        "remote restic lock never appeared under {}",
        locks_dir.display()
    );

    let child = child.0.take().unwrap();
    let pid = Pid::from_child(&child);
    kill_process(pid, Signal::INT).unwrap();
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(130),
        "expected exit 130 on SIGINT, got {:?}\n{stderr}",
        out.status
    );

    let remaining_locks: Vec<_> = fs::read_dir(&locks_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        remaining_locks,
        Vec::<std::ffi::OsString>::new(),
        "stale remote restic locks left after SIGINT:\n{stderr}"
    );

    run_static_holo_ok(
        fx,
        rclone_conf,
        password,
        &["backup", "prune", "--remote"],
        "prune after SIGINT",
    );
    fs::remove_file(app_dir.join("random-sigint.bin")).unwrap();
}

fn run_static_holo_ok(
    fx: &Fixture,
    rclone_conf: &Path,
    password: &str,
    args: &[&str],
    label: &str,
) {
    let out = static_holo(fx, "config.toml")
        .env("RCLONE_CONFIG", rclone_conf)
        .env("RESTIC_PASSWORD", password)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{label} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn verify_direct_to_remote_roundtrip(
    fx: &Fixture,
    rclone_conf: &Path,
    password: &str,
    backups: &Path,
    app_dir: &Path,
) {
    fs::write(app_dir.join("keep.txt"), b"direct-v2").unwrap();
    run_static_holo_ok(
        fx,
        rclone_conf,
        password,
        &["backup", "create"],
        "direct-to-remote backup",
    );
    assert!(
        !backups.join("repo").exists(),
        "backup_keep_local = 0 must not create a local repo"
    );
    fs::write(app_dir.join("keep.txt"), b"stale").unwrap();
    run_static_holo_ok(
        fx,
        rclone_conf,
        password,
        &["restore", "latest", "app", "--remote", "--discard-old"],
        "direct-to-remote restore",
    );
    assert_eq!(fs::read(app_dir.join("keep.txt")).unwrap(), b"direct-v2");
}

fn configure_restic_contract(
    fx: &Fixture,
    data: &Path,
    backups: &Path,
    remote_store: &Path,
    rclone_conf: &Path,
) -> String {
    fs::create_dir_all(data).unwrap();
    fs::create_dir_all(remote_store).unwrap();
    fs::write(
        rclone_conf,
        format!(
            "[localremote]\ntype = alias\nremote = {}\n",
            remote_store.display()
        ),
    )
    .unwrap();
    for (key, value) in [
        ("data_dir", data.to_str().unwrap()),
        ("backup_dir", backups.to_str().unwrap()),
        ("backup_remote", "localremote:"),
        ("hostname", "testhost"),
        ("uid", "23456"),
        ("gid", "23456"),
    ] {
        fx.holo("config.toml")
            .args(["config", "set", key, value])
            .assert()
            .success();
    }
    let image = fx.image("restic-app", "v1");
    fx.publish("restic-app", "v1");
    let stack_dir = fx.stack_dir("stacks", "restic");
    Fixture::service(
        &stack_dir,
        "app",
        &image,
        "    labels:\n      holo.backup.exclude: |\n        lit$$var.log\n    volumes:\n      - ${HOLO_DATA_DIR}/app:/config\n      - ${HOLO_DATA_DIR}/app/nested:/config/nested:ro\n",
    );
    fs::write(
        stack_dir.join("app/backup.toml"),
        "exclude = [\"cache/\", \"slashless\", \"*.tmp\", \"trail\\\\ \"]\n",
    )
    .unwrap();
    fx.add("config.toml", &stack_dir);
    let stack = format!("{}-restic", fx.prefix);
    fx.up(&stack);
    stack
}

/// Exercises the full Restic helper container contract against a real Docker
/// daemon with the static musl `holo` binary, static `restic`, and `rclone`:
/// privilege drop + host-owned repo/cache, `.gitignore` exclusions + empty
/// dirs + literal `$` + trailing whitespace + device skipping + nested bind,
/// Unix-socket `rclone` bridge, `restic copy` + remote restore after local
/// expiry, root `2750` + POSIX ACLs, UID remap + `security.capability`, and
/// graceful SIGINT lock release.
#[test]
#[ignore = "needs a real Docker daemon and static musl binary; run `mise run test:docker`"]
fn real_restic_backup_bridge_copy_metadata_and_sigint_contract() {
    let fx = Fixture::new();
    assert_eq!(
        docker(&["ps", "-q", "--filter", "label=holo.helper=1"]).trim(),
        "",
        "refusing to run while holo.helper=1 containers are running"
    );

    let host_owner = (
        rustix::process::geteuid().as_raw(),
        rustix::process::getegid().as_raw(),
    );
    let password = "real-docker-restic-test-pass";
    let work_tmp = TempDir::new().unwrap();
    let _cleanup = RootCleanupGuard {
        prefix: fx.prefix.clone(),
        dir: work_tmp.path().to_path_buf(),
    };
    let data = work_tmp.path().join("appdata");
    let backups = work_tmp.path().join("backups");
    let remote_store = work_tmp.path().join("remote-store");
    let rclone_conf = work_tmp.path().join("rclone.conf");
    let stack = configure_restic_contract(&fx, &data, &backups, &remote_store, &rclone_conf);

    let app_dir = data.join("app");
    let (expected_acl, expected_cap) = seed_real_restic_app_tree(&fx, &app_dir, host_owner);

    // 1. Local + remote copy backup via real holo-helper:empty.
    run_static_holo_ok(
        &fx,
        &rclone_conf,
        password,
        &["backup", "create"],
        "local+remote backup",
    );
    assert!(running(&container(&stack, "app")));
    assert_tree_owned_by(&backups.join("repo"), host_owner);
    assert_tree_owned_by(&fx.path("cache/holo/restic"), host_owner);

    // 2. Expire local repo, remap uid/gid, and restore from remote via Unix-socket bridge.
    fs::remove_dir_all(backups.join("repo")).unwrap();
    for (key, value) in [
        ("backup_keep_local", "0"),
        ("uid", &host_owner.0.to_string()),
        ("gid", &host_owner.1.to_string()),
    ] {
        fx.holo("config.toml")
            .args(["config", "set", key, value])
            .assert()
            .success();
    }
    fs::write(
        app_dir.join("keep.txt"),
        b"overwritten-before-remote-restore",
    )
    .unwrap();
    run_static_holo_ok(
        &fx,
        &rclone_conf,
        password,
        &["restore", "latest", "app", "--remote", "--discard-old"],
        "remote restore",
    );
    assert!(running(&container(&stack, "app")));
    verify_restored_tree_and_remap(&fx, &app_dir, &expected_acl, &expected_cap, host_owner);

    // 3. Direct-to-remote backup & restore through Unix-socket rclone bridge.
    verify_direct_to_remote_roundtrip(&fx, &rclone_conf, password, &backups, &app_dir);

    // 4. Graceful SIGINT during direct-to-remote bridge backup releases the remote lock.
    verify_sigint_releases_remote_lock(
        &fx,
        work_tmp.path(),
        &rclone_conf,
        &remote_store,
        &app_dir,
        password,
    );
    assert!(running(&container(&stack, "app")));
}

fn write_incompressible_file(path: &Path, len: usize, mut seed: u64) -> String {
    let mut file = fs::File::create(path).unwrap();
    let mut sha = Sha256::new();
    let mut chunk = vec![0_u8; 256 * 1024];
    let mut remaining = len;
    while remaining > 0 {
        let take = remaining.min(chunk.len());
        for byte in &mut chunk[..take] {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *byte = (seed & 0xff) as u8;
        }
        file.write_all(&chunk[..take]).unwrap();
        sha.update(&chunk[..take]);
        remaining -= take;
    }
    file.sync_all().unwrap();
    let mut digest = String::with_capacity(64);
    for byte in sha.finalize() {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}

fn sha256_file(path: &Path) -> String {
    use std::io::Read as _;
    let mut file = fs::File::open(path).unwrap();
    let mut sha = Sha256::new();
    let mut buf = vec![0_u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    let mut digest = String::with_capacity(64);
    for byte in sha.finalize() {
        let _ = write!(digest, "{byte:02x}");
    }
    digest
}

const REAL_BTRFS_BIG_BYTES: usize = 260 * 1024 * 1024;
const REAL_BTRFS_BIG_BYTES_U64: u64 = REAL_BTRFS_BIG_BYTES as u64;

fn btrfs_free_bytes(path: &Path) -> u64 {
    // Commit pending btrfs transactions so `statvfs` reports settled space
    // immediately after removing `.replaced-*` or rewriting large files.
    let dir = fs::File::open(path).unwrap();
    rustix::fs::syncfs(&dir).unwrap();
    let stat = rustix::fs::statvfs(path).unwrap();
    stat.f_bavail.saturating_mul(stat.f_frsize)
}

fn btrfs_shared_bytes(a: &Path, b: &Path) -> u64 {
    let out = run(
        "btrfs",
        &[
            "filesystem",
            "du",
            "--raw",
            a.to_str().unwrap(),
            b.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "btrfs filesystem du failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let target_a = a.to_string_lossy();
    let target_b = b.to_string_lossy();
    let shared: Vec<u64> = text
        .lines()
        .skip(1)
        .filter(|line| line.ends_with(target_a.as_ref()) || line.ends_with(target_b.as_ref()))
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let _total = cols.next()?.parse::<u64>().ok()?;
            let _exclusive = cols.next()?.parse::<u64>().ok()?;
            cols.next()?.parse::<u64>().ok()
        })
        .collect();
    assert_eq!(shared.len(), 2, "unexpected btrfs du output:\n{text}");
    shared[0].min(shared[1])
}

struct RealReflinkHashes {
    big: String,
    corrupt: String,
    db: String,
    unchanged_db: String,
    extra_nocow: String,
    fixed_sec: i64,
}

fn seed_real_btrfs_reflink_tree(app_dir: &Path) -> RealReflinkHashes {
    use rustix::fs::{AtFlags, Timespec, Timestamps};
    use std::os::unix::fs::symlink;

    let big = write_incompressible_file(
        &app_dir.join("big.bin"),
        REAL_BTRFS_BIG_BYTES,
        0x9e37_79b9_7f4a_7c15,
    );
    let corrupt = write_incompressible_file(
        &app_dir.join("corrupt.bin"),
        64 * 1024,
        0x1234_5678_9abc_def0,
    );
    let db = write_incompressible_file(
        &app_dir.join("config/Databases/library.db"),
        64 * 1024,
        0xfedc_ba98_7654_3210,
    );
    let unchanged_db = write_incompressible_file(
        &app_dir.join("config/Databases/unchanged.db"),
        64 * 1024,
        0x4444_5555_6666_7777,
    );
    let extra_nocow = write_incompressible_file(
        &app_dir.join("extra_nocow.db"),
        64 * 1024,
        0x8888_9999_aaaa_bbbb,
    );
    let fixed_time = Timespec {
        tv_sec: 1_735_787_045,
        tv_nsec: 0,
    };
    rustix::fs::utimensat(
        rustix::fs::CWD,
        app_dir.join("corrupt.bin"),
        &Timestamps {
            last_access: fixed_time,
            last_modification: fixed_time,
        },
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();
    fs::create_dir_all(app_dir.join("become-dir")).unwrap();
    fs::write(app_dir.join("become-dir/inside.txt"), b"from-dir").unwrap();
    symlink("big.bin", app_dir.join("become-link")).unwrap();
    fs::write(app_dir.join("become-sock"), b"was-regular").unwrap();
    let _ = write_incompressible_file(&app_dir.join("hl1.bin"), 64 * 1024, 0x5555_aaaa_3333_cccc);
    fs::hard_link(app_dir.join("hl1.bin"), app_dir.join("hl2.bin")).unwrap();
    RealReflinkHashes {
        big,
        corrupt,
        db,
        unchanged_db,
        extra_nocow,
        fixed_sec: fixed_time.tv_sec,
    }
}

fn rewrite_as_live_nocow_file(path: &Path) {
    use std::io::Write as _;
    use std::os::fd::AsFd as _;

    let bytes = fs::read(path).unwrap();
    let tmp = path.with_extension("nocow-tmp");
    let mut file = fs::File::create(&tmp).unwrap();
    holo_sys::btrfs::set_nocow(file.as_fd()).unwrap();
    file.write_all(&bytes).unwrap();
    drop(file);
    fs::rename(&tmp, path).unwrap();
    assert_real_nocow(path, true);
}

fn mutate_real_btrfs_reflink_tree(
    app_dir: &Path,
    fixed_sec: i64,
) -> std::os::unix::net::UnixListener {
    use rustix::fs::{AtFlags, Timespec, Timestamps};
    use std::os::unix::net::UnixListener;

    let _ = write_incompressible_file(
        &app_dir.join("corrupt.bin"),
        64 * 1024,
        0xdead_beef_cafe_0001,
    );
    let fixed_time = Timespec {
        tv_sec: fixed_sec,
        tv_nsec: 0,
    };
    rustix::fs::utimensat(
        rustix::fs::CWD,
        app_dir.join("corrupt.bin"),
        &Timestamps {
            last_access: fixed_time,
            last_modification: fixed_time,
        },
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();
    let _ = write_incompressible_file(
        &app_dir.join("config/Databases/library.db"),
        64 * 1024,
        0x0bad_f00d_1111_2222,
    );
    // Keep `config/Databases/unchanged.db` identical and `+C`, and mark live
    // `extra_nocow.db` `+C` with identical bytes so accidental reflinking would
    // leave shared extents detectable by `btrfs filesystem du`.
    rewrite_as_live_nocow_file(&app_dir.join("extra_nocow.db"));
    fs::remove_dir_all(app_dir.join("become-dir")).unwrap();
    fs::write(app_dir.join("become-dir"), b"live-file").unwrap();
    fs::remove_file(app_dir.join("become-link")).unwrap();
    fs::create_dir_all(app_dir.join("become-link")).unwrap();
    fs::write(app_dir.join("become-link/stale"), b"stale").unwrap();
    fs::remove_file(app_dir.join("become-sock")).unwrap();
    let sock = UnixListener::bind(app_dir.join("become-sock")).unwrap();
    fs::create_dir_all(app_dir.join("cache")).unwrap();
    fs::write(app_dir.join("cache/drop.bin"), b"excluded").unwrap();
    sock
}

fn assert_real_btrfs_reflink_result(
    data: &Path,
    app_dir: &Path,
    hashes: &RealReflinkHashes,
) -> PathBuf {
    use std::os::unix::fs::MetadataExt as _;

    let replaced = fs::read_dir(data)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(".app.replaced-"))
        })
        .unwrap();

    for (rel, expected) in [
        ("big.bin", hashes.big.as_str()),
        ("corrupt.bin", hashes.corrupt.as_str()),
        ("config/Databases/library.db", hashes.db.as_str()),
        (
            "config/Databases/unchanged.db",
            hashes.unchanged_db.as_str(),
        ),
        ("extra_nocow.db", hashes.extra_nocow.as_str()),
    ] {
        assert_eq!(sha256_file(&app_dir.join(rel)), expected, "sha256 {rel}");
    }
    assert_eq!(
        (
            fs::read(app_dir.join("become-dir/inside.txt")).unwrap(),
            fs::symlink_metadata(app_dir.join("become-link"))
                .unwrap()
                .file_type()
                .is_symlink(),
            fs::read(app_dir.join("become-sock")).unwrap(),
            app_dir.join("cache/drop.bin").exists(),
        ),
        (b"from-dir".to_vec(), true, b"was-regular".to_vec(), false)
    );
    let hl1 = fs::symlink_metadata(app_dir.join("hl1.bin")).unwrap();
    let hl2 = fs::symlink_metadata(app_dir.join("hl2.bin")).unwrap();
    assert_eq!((hl1.ino(), hl1.nlink()), (hl2.ino(), 2));
    assert_real_btrfs_extent_sharing(app_dir, &replaced);
    replaced
}

fn assert_real_btrfs_extent_sharing(app_dir: &Path, replaced: &Path) {
    let shared_big = btrfs_shared_bytes(&app_dir.join("big.bin"), &replaced.join("big.bin"));
    assert!(
        shared_big >= 200 * 1024 * 1024,
        "expected >= 200 MiB shared extents on real btrfs, got {shared_big}"
    );
    for (rel, expect_nocow) in [
        ("config/Databases/library.db", true),
        ("config/Databases/unchanged.db", true),
        ("extra_nocow.db", false),
    ] {
        let live = app_dir.join(rel);
        let old = replaced.join(rel);
        assert_real_nocow(&live, expect_nocow);
        assert_eq!(
            btrfs_shared_bytes(&live, &old),
            0,
            "+C file {rel} must never share extents with live/replaced copy"
        );
    }
}

fn setup_real_btrfs_reflink_stack(fx: &Fixture, data: &Path) -> String {
    fs::create_dir_all(data).unwrap();
    fx.holo("config.toml")
        .args(["config", "set", "data_dir", data.to_str().unwrap()])
        .assert()
        .success();
    let image = fx.image("reflink-app", "v1");
    fx.publish("reflink-app", "v1");
    let stack_dir = fx.stack_dir("stacks", "reflink");
    Fixture::service(
        &stack_dir,
        "app",
        &image,
        "    labels:\n      holo.btrfs.nocow: /config/Databases\n    volumes:\n      - ${HOLO_DATA_DIR}/app/config:/config\n",
    );
    fs::write(
        stack_dir.join("app/backup.toml"),
        "exclude = [\"cache/\"]\n",
    )
    .unwrap();
    fx.add("config.toml", &stack_dir);
    let stack = format!("{}-reflink", fx.prefix);
    fx.up(&stack);
    stack
}

fn verify_real_btrfs_low_space_refusal(
    fx: &Fixture,
    stack: &str,
    data: &Path,
    backups: &Path,
    password: &str,
    replaced: &Path,
) {
    let app_dir = data.join("app");
    fs::remove_dir_all(replaced).unwrap();
    let mutated_hash = write_incompressible_file(
        &app_dir.join("big.bin"),
        REAL_BTRFS_BIG_BYTES,
        0x7777_8888_9999_aaaa,
    );
    let free = btrfs_free_bytes(data);
    assert!(
        free < REAL_BTRFS_BIG_BYTES_U64,
        "expected free space ({free} B) below {REAL_BTRFS_BIG_BYTES_U64} B before refusal check"
    );
    let cname = container(stack, "app");
    let started_before = docker(&["inspect", "--format", "{{.State.StartedAt}}", &cname]);

    let refused = static_holo(fx, "config.toml")
        .env("HOLO_BACKUP_DIR", backups)
        .env("RESTIC_PASSWORD", password)
        .args(["restore", "latest", "app"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("app needs") && stderr.contains("reserve") && stderr.contains("free"),
        "{stderr}"
    );
    assert_eq!(
        docker(&["inspect", "--format", "{{.State.StartedAt}}", &cname]),
        started_before,
        "deferred space refusal must not stop or restart container"
    );
    assert!(!fs::read_dir(data).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".restore-")
    }));
    assert_eq!(sha256_file(&app_dir.join("big.bin")), mutated_hash);
}

/// Exercises real kernel `FICLONE` reflink-seeded restore inside
/// `holo-helper:empty` on CI's 512 MiB loop-mounted btrfs image:
/// restores a ~240 MiB incompressible app when free space is strictly smaller
/// than the app, verifies physical extent sharing via `btrfs filesystem du`,
/// verifies `+C` DB non-sharing, same-size/same-mtime repair, type transitions,
/// hardlinks, exclusions, helper-free `--dry-run`, and real low-space refusal.
#[test]
#[ignore = "needs a real Docker daemon and HOLO_TEST_REAL_BTRFS_DIR; run `mise run test:docker`"]
fn real_btrfs_reflink_restore_contract() {
    let fx = Fixture::new();
    let btrfs_root = std::env::var("HOLO_TEST_REAL_BTRFS_DIR").unwrap_or_default();
    assert!(
        !btrfs_root.is_empty(),
        "HOLO_TEST_REAL_BTRFS_DIR must be set to a mounted btrfs directory"
    );
    assert!(
        docker(&["ps", "-q", "--filter", "label=holo.helper=1"])
            .trim()
            .is_empty(),
        "refusing to run while holo.helper=1 containers are running"
    );

    let btrfs_work = tempfile::Builder::new()
        .prefix(&format!("{}-reflink-", fx.prefix))
        .tempdir_in(&btrfs_root)
        .unwrap();
    let _cleanup = RootCleanupGuard {
        prefix: fx.prefix.clone(),
        dir: btrfs_work.path().to_path_buf(),
    };
    let data = btrfs_work.path().join("appdata");
    let backups_tmp = TempDir::new().unwrap();
    let backups = backups_tmp.path().join("backups");
    let password = "btrfs-reflink-real-docker-pass";
    let stack = setup_real_btrfs_reflink_stack(&fx, &data);

    let app_dir = data.join("app");
    let hashes = seed_real_btrfs_reflink_tree(&app_dir);
    let free = btrfs_free_bytes(&data);
    assert!(
        free < REAL_BTRFS_BIG_BYTES_U64,
        "expected free space ({free} B) strictly below {REAL_BTRFS_BIG_BYTES_U64} B app size on 512 MiB btrfs image"
    );

    let backup = static_holo(&fx, "config.toml")
        .env("HOLO_BACKUP_DIR", &backups)
        .env("RESTIC_PASSWORD", password)
        .args(["backup", "create"])
        .output()
        .unwrap();
    assert!(
        backup.status.success(),
        "backup failed:\n{}",
        String::from_utf8_lossy(&backup.stderr)
    );

    let _sock = mutate_real_btrfs_reflink_tree(&app_dir, hashes.fixed_sec);

    let dry = static_holo(&fx, "config.toml")
        .env("HOLO_BACKUP_DIR", &backups)
        .env("RESTIC_PASSWORD", password)
        .args(["restore", "latest", "app", "--dry-run"])
        .output()
        .unwrap();
    let dry_err = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry.status.success() && dry_err.contains("space unconfirmed for app"),
        "{dry_err}"
    );

    let restored = static_holo(&fx, "config.toml")
        .env("HOLO_BACKUP_DIR", &backups)
        .env("RESTIC_PASSWORD", password)
        .args(["restore", "latest", "app"])
        .output()
        .unwrap();
    let restore_err = String::from_utf8_lossy(&restored.stderr);
    assert!(
        restored.status.success()
            && restore_err.contains("seeding unchanged files from live folder")
            && restore_err.contains("space check passed:")
            && restore_err.contains("reused "),
        "{restore_err}"
    );
    assert!(running(&container(&stack, "app")));

    let replaced = assert_real_btrfs_reflink_result(&data, &app_dir, &hashes);
    verify_real_btrfs_low_space_refusal(&fx, &stack, &data, &backups, password, &replaced);
}
