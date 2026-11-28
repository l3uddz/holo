//! End-to-end tests of the `holo` binary. `docker` and plugins are replaced by
//! shell scripts on `PATH`, so no Docker daemon is needed.
#![cfg(unix)]
// Test helpers outside #[test] functions also unwrap.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

/// Fake `docker`: logs its arguments and `HOLO_*` environment, records
/// `login` stdin, and answers `compose config --format json` with a resolved
/// secret, a diagnostic quoting it, and one bind mount inside and one outside
/// the data directory.
const FAKE_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
env | grep '^HOLO_' | grep -v '^HOLO_TEST_DIR=' | sort > "$HOLO_TEST_DIR/docker.env"
case "$*" in
  login*) cat > "$HOLO_TEST_DIR/login.stdin" ;;
  *"config --format json"*)
    printf '{"services":{"a":{"environment":{"TOKEN":"json-s3cret"},"volumes":[{"type":"bind","source":"%s/a"},{"type":"bind","source":"%s/outside"}]}}}' "$HOLO_DATA_DIR" "$HOLO_TEST_DIR"
    echo "diagnostic json-s3cret" >&2 ;;
esac
"#;

/// Fake `docker` whose `pull` fails; it prints no config, so the bind-mount
/// check is skipped.
const FAILING_DOCKER: &str = r#"#!/bin/sh
echo "$*" >> "$HOLO_TEST_DIR/docker.log"
case "$*" in *pull*) exit 7 ;; esac
"#;

/// `PATH` directories of fake programs, by name.
const BINS: &[(&str, &[(&str, &str)])] = &[
    (
        "default",
        &[
            ("docker", FAKE_DOCKER),
            ("holo-hello", "#!/bin/sh\necho \"hello $*\"\nexit 3\n"),
            ("holo-killed", "#!/bin/sh\nkill -TERM $$\n"),
            (
                "holo-env",
                "#!/bin/sh\necho \"$HOLO_LOG $HOLO_HOSTNAME $HOLO_DATA_DIR\"\n",
            ),
        ],
    ),
    ("failing-pull", &[("docker", FAILING_DOCKER)]),
];

/// Writes every fake program once per test process, before any test can
/// spawn a process, into a directory unique to that process. Writing
/// executables while other threads or processes fork can make exec fail with
/// ETXTBSY ("Text file busy"), because a forked child briefly holds the open
/// file.
fn bins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("holo-cli-bins-{}", std::process::id()));
        for (bin, programs) in BINS {
            let dir = root.join(bin);
            fs::create_dir_all(&dir).unwrap();
            for (name, contents) in *programs {
                let path = dir.join(name);
                fs::write(&path, contents).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        root
    })
}

struct Fixture {
    tmp: TempDir,
    bin: &'static str,
}

impl Fixture {
    /// A stack with `core/redis`, `core/cloudflared`, and a disabled `app/plex`.
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let fixture = Self {
            tmp,
            bin: "default",
        };
        fixture.write("stack/compose.yml", "services: {}\n");
        for service in ["core/redis", "core/cloudflared", "app/plex"] {
            fixture.write(&format!("stack/{service}/compose.yml"), "services: {}\n");
        }
        fixture.write("stack/app/plex/.disabled", "");
        fixture
    }

    /// Uses another directory of fake programs from [`BINS`].
    fn with_bin(mut self, bin: &'static str) -> Self {
        self.bin = bin;
        self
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
        fs::read_to_string(self.path(relative)).unwrap()
    }

    /// `holo` run from the stack root in a clean environment: the fake
    /// programs and system directories on `PATH`, and a fixture config file.
    fn holo(&self) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("holo"));
        cmd.current_dir(self.path("stack"))
            .env_clear()
            .env("PATH", path_with(&bins().join(self.bin)))
            .env("HOLO_TEST_DIR", self.tmp.path())
            .env("HOLO_CONFIG", self.path("config.toml"));
        cmd
    }

    fn set(&self, key: &str, value: &str) {
        self.holo()
            .args(["config", "set", key, value])
            .assert()
            .success();
    }
}

fn path_with(dir: &Path) -> String {
    format!("{}:/usr/bin:/bin", dir.display())
}

#[test]
fn help_lists_docker_and_plugins() {
    Fixture::new()
        .holo()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("docker"))
        .stdout(predicate::str::contains("holo-<name>"));
}

#[test]
fn docker_ls_shows_state_in_deploy_order() {
    Fixture::new()
        .holo()
        .args(["docker", "ls"])
        .assert()
        .success()
        .stdout("enabled   core/cloudflared\nenabled   core/redis\ndisabled  app/plex\n");
}

#[test]
fn docker_enable_and_disable_toggle_the_marker() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "enable", "plex"])
        .assert()
        .success();
    assert!(!fx.path("stack/app/plex/.disabled").exists());
    fx.holo()
        .args(["docker", "disable", "core/redis"])
        .assert()
        .success();
    assert!(fx.path("stack/core/redis/.disabled").is_file());
    fx.holo()
        .args(["docker", "enable", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no service named `nope`"));
}

#[test]
fn docker_config_generates_includes_and_validates() {
    let fx = Fixture::new();
    fx.holo().args(["docker", "config"]).assert().success();
    assert_eq!(
        fx.read("stack/compose.auto.yml"),
        "include:\n  - ./core/cloudflared/compose.yml\n  - ./core/redis/compose.yml\n"
    );
    assert_eq!(
        fx.read("docker.log"),
        "compose -f compose.yml -f compose.auto.yml config --quiet\n"
    );
}

#[test]
fn docker_up_runs_the_deploy_sequence_without_ghcr_token() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("skipping GHCR login"));
    assert_eq!(
        fx.read("docker.log"),
        "compose -f compose.yml -f compose.auto.yml config --format json\n\
         compose -f compose.yml -f compose.auto.yml pull\n\
         compose -f compose.yml -f compose.auto.yml up -d --remove-orphans\n\
         image prune -a -f\n"
    );
}

#[test]
fn docker_up_logs_in_with_token_on_stdin() {
    let fx = Fixture::new();
    fx.write("stack/.env", "GHCR_USER=someone\nGHCR_TOKEN=s3cret\n");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stdout(predicate::str::contains("s3cret").not())
        .stderr(predicate::str::contains("s3cret").not());
    let log = fx.read("docker.log");
    assert!(
        log.contains("login ghcr.io -u someone --password-stdin\n"),
        "{log}"
    );
    assert!(!log.contains("s3cret"), "{log}");
    assert_eq!(fx.read("login.stdin"), "s3cret");
}

#[test]
fn unparsable_env_lines_never_reach_the_output() {
    let fx = Fixture::new();
    fx.write(
        "stack/.env",
        "GHCR_USER=someone\nGHCR_TOKEN=s3cret\nBROKEN='s3cret\n",
    );
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stdout(predicate::str::contains("s3cret").not())
        .stderr(predicate::str::contains("s3cret").not())
        .stderr(predicate::str::contains("could not be parsed"));
}

#[test]
fn docker_up_honours_a_data_dir_override_from_the_environment() {
    let fx = Fixture::new();
    let data = fx.path("env-data");
    fx.holo()
        .env("HOLO_DATA_DIR", &data)
        .args(["docker", "up"])
        .assert()
        .success();
    assert!(data.join("a").is_dir());
}

#[test]
fn docker_works_in_a_stack_without_services() {
    let fx = Fixture::new();
    fx.write("bare/compose.yml", "services: {}\n");
    fx.holo()
        .current_dir(fx.path("bare"))
        .args(["docker", "config"])
        .assert()
        .success();
    assert_eq!(
        fx.read("bare/compose.auto.yml"),
        "# No core/* or app/* compose.yml found\n"
    );
}

#[test]
fn docker_up_stops_when_a_command_fails() {
    let fx = Fixture::new().with_bin("failing-pull");
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("skipping bind-mount check"))
        .stderr(predicate::str::contains("pull` failed"));
    assert!(!fx.read("docker.log").contains(" up -d"));
}

#[test]
fn docker_down_removes_orphans() {
    let fx = Fixture::new();
    fx.holo().args(["docker", "down"]).assert().success();
    assert_eq!(
        fx.read("docker.log"),
        "compose -f compose.yml -f compose.auto.yml down --remove-orphans\n"
    );
}

#[test]
fn docker_finds_the_stack_from_a_service_dir_or_dir_flag() {
    let fx = Fixture::new();
    fx.holo()
        .current_dir(fx.path("stack/core/redis"))
        .args(["docker", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("core/redis"));
    fx.holo()
        .current_dir(fx.tmp.path())
        .args(["docker", "ls"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no stack found"));
    fx.holo()
        .current_dir(fx.tmp.path())
        .args(["docker", "--dir", "stack", "ls"])
        .assert()
        .success();
}

#[test]
fn external_plugin_receives_args_and_exit_code() {
    let fx = Fixture::new();
    fx.holo()
        .args(["hello", "a", "--flag"])
        .assert()
        .code(3)
        .stdout("hello a --flag\n");
}

#[test]
fn unknown_or_unsafe_plugin_names_fail() {
    let fx = Fixture::new();
    fx.holo()
        .arg("nope")
        .assert()
        .failure()
        .stderr(predicate::str::contains("no `holo-nope` on PATH"));
    fx.holo()
        .arg("../default/docker")
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid command name"));
}

#[test]
fn config_set_get_list_unset_and_path() {
    let fx = Fixture::new();
    fx.holo()
        .args(["config", "get", "data_dir"])
        .assert()
        .success()
        .stdout("/opt\n");
    fx.set("public_domain", "example.com");
    assert_eq!(fx.read("config.toml"), "public_domain = \"example.com\"\n");
    fx.holo()
        .args(["config", "get", "public_domain"])
        .assert()
        .success()
        .stdout("example.com\n");
    fx.holo()
        .arg("config")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "data_dir       HOLO_DATA_DIR       /opt (default)",
        ))
        .stdout(predicate::str::contains(
            "public_domain  HOLO_PUBLIC_DOMAIN  example.com",
        ))
        .stdout(predicate::str::contains(
            "public_ip      HOLO_PUBLIC_IP      (unset)",
        ));
    fx.holo()
        .args(["config", "unset", "public_domain"])
        .assert()
        .success();
    fx.holo()
        .args(["config", "get", "public_domain"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("`public_domain` is not set"));
    fx.holo()
        .args(["config", "path"])
        .assert()
        .success()
        .stdout(format!("{}\n", fx.path("config.toml").display()));
}

#[test]
fn config_rejects_invalid_values_and_keys() {
    let fx = Fixture::new();
    fx.holo()
        .args(["config", "set", "public_ip", "not-an-ip"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("public_ip must be an IP address"));
    fx.holo()
        .args(["config", "set", "nope", "x"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid value 'nope'"));
    fx.write("config.toml", "bogus = 1\n");
    fx.holo()
        .args(["docker", "ls"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown key `bogus`"));
}

#[test]
fn docker_receives_preferences_and_environment_overrides_them() {
    let fx = Fixture::new();
    fx.set("public_domain", "example.com");
    fx.set("lan_ip", "192.0.2.10");
    fx.holo().args(["docker", "config"]).assert().success();
    assert_eq!(
        fx.read("docker.env"),
        "HOLO_CONFIG=".to_owned()
            + &fx.path("config.toml").display().to_string()
            + "\nHOLO_DATA_DIR=/opt\nHOLO_LAN_IP=192.0.2.10\nHOLO_PUBLIC_DOMAIN=example.com\n"
    );
    fx.holo()
        .env("HOLO_PUBLIC_DOMAIN", "override.test")
        .args(["docker", "config"])
        .assert()
        .success();
    assert!(
        fx.read("docker.env")
            .contains("HOLO_PUBLIC_DOMAIN=override.test\n")
    );
}

#[test]
fn docker_up_creates_bind_mounts_inside_the_data_dir_only() {
    let fx = Fixture::new();
    let data = fx.path("data");
    fx.set("data_dir", data.to_str().unwrap());
    fx.holo()
        .args(["docker", "up"])
        .assert()
        .success()
        .stderr(predicate::str::contains("creating"));
    assert!(data.join("a").is_dir());
    assert!(!fx.path("outside").exists());
}

#[test]
fn verbosity_flags_adjust_logging() {
    let fx = Fixture::new();
    fx.holo()
        .args(["docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("configuration is valid"))
        .stderr(predicate::str::contains("running `docker").not());
    fx.holo()
        .args(["-v", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("running `docker compose"));
    fx.holo()
        .args(["-vv", "docker", "config"])
        .assert()
        .success()
        .stderr(predicate::str::contains("with HOLO_DATA_DIR=/opt"));
    fx.holo()
        .args(["-q", "docker", "config"])
        .assert()
        .success()
        .stderr("");
}

#[test]
fn plugins_receive_preferences_and_log_level() {
    let fx = Fixture::new();
    fx.set("hostname", "box");
    fx.holo()
        .arg("env")
        .assert()
        .success()
        .stdout("info box /opt\n");
    fx.holo()
        .args(["-vv", "env"])
        .assert()
        .success()
        .stdout("trace box /opt\n");
}

#[test]
fn resolved_compose_config_never_reaches_the_output() {
    let fx = Fixture::new();
    fx.holo()
        .args(["-vv", "docker", "up"])
        .assert()
        .success()
        .stdout(predicate::str::contains("json-s3cret").not())
        .stderr(predicate::str::contains("json-s3cret").not());
}

#[test]
fn flags_after_the_plugin_name_go_to_the_plugin() {
    Fixture::new()
        .holo()
        .args(["hello", "-v", "--help"])
        .assert()
        .code(3)
        .stdout("hello -v --help\n");
}

#[test]
fn plugin_killed_by_a_signal_exits_with_128_plus_signal() {
    Fixture::new().holo().arg("killed").assert().code(128 + 15);
}

#[test]
fn relative_config_path_is_saved_in_the_current_directory() {
    let fx = Fixture::new();
    fx.holo()
        .env("HOLO_CONFIG", "holo.toml")
        .args(["config", "set", "hostname", "box"])
        .assert()
        .success();
    assert_eq!(fx.read("stack/holo.toml"), "hostname = \"box\"\n");
}
