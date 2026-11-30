//! The backup CLI with an isolated config and a Docker stand-in.

#![cfg(target_os = "linux")]
// Fixture failures abort the test and point to the failed setup step.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use assert_cmd::assert::OutputAssertExt as _;
use predicates::prelude::*;
use tempfile::TempDir;

const DOCKER: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$DOCKER_LOG"
case "$1" in
  compose)
    if [ "$FAKE_COMPOSE_FAILURE" = 1 ]; then exit 1; fi
    case "$*" in
      *--format*json*) if [ -f resolved.json ]; then cat resolved.json; else echo '{}'; fi ;;
      *--services*) : ;;
      *) : ;;
    esac
    ;;
  image) test -f "$FAKE_ROOT/image" ;;
  import) cat >/dev/null; touch "$FAKE_ROOT/image" ;;
  run)
    if [ "$FAKE_STATIC_ERROR" = 1 ]; then
        echo 'exec /holo: no such file or directory' >&2
        exit 255
    fi
    while [ "$1" != --entrypoint ]; do shift; done
    exe=$2
    shift 3
    if [ -n "$FAKE_FAILED_APP" ] && [ "${3##*/}" = "$FAKE_FAILED_APP" ]; then
        echo 'test archive failure' >&2
        exit 1
    fi
    exec "$exe" "$@"
    ;;
  *) exit 2 ;;
esac
"#;

fn bin() -> &'static Path {
    static BIN: OnceLock<TempDir> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = TempDir::new().unwrap();
        executable(&dir.path().join("docker"), DOCKER);
        executable(&dir.path().join("holo-backup"), "#!/bin/sh\nexit 42\n");
        dir
    })
    .path()
}

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let fx = Self(TempDir::new().unwrap());
        let root = fx.0.path().display();
        fx.write("config/config.toml", &format!(
            "data_dir = \"{root}/data\"\nbackup_dir = \"{root}/backups\"\n[stacks]\nmedia = \"{root}/stack\"\n"
        ));
        fx.write("config/env.toml", "TOKEN = \"sample-secret-value\"\n");
        fx.write("stack/.holo-stack", "");
        fx
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn app(&self, name: &str) {
        self.write(&format!("stack/{name}/compose.yml"), "services: {}\n");
        self.write(&format!("data/{name}/data"), "app data\n");
    }

    fn holo(&self) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("holo"));
        command
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin().display()))
            .env("HOLO_CONFIG", self.path("config/config.toml"))
            .env("DOCKER_LOG", self.path("docker.log"))
            .env("FAKE_ROOT", self.0.path());
        command
    }

    fn create(&self) -> Command {
        let mut cmd = self.holo();
        cmd.args(["backup", "create"]);
        cmd
    }

    fn run(&self) -> PathBuf {
        let runs: Vec<_> = fs::read_dir(self.path("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(runs.len(), 1, "{runs:?}");
        runs[0].clone()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("docker.log")).unwrap()
    }
}

fn members(path: &Path) -> Vec<PathBuf> {
    let file = fs::File::open(path).unwrap();
    let data = zstd::Decoder::new(file).unwrap();
    tar::Archive::new(data)
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().path().unwrap().into_owned())
        .collect()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_run_contains_private_archives_and_passes_exact_helper_flags() {
    let fx = Fixture::new();
    fx.app("media");
    fx.app("library");
    fx.write("stack/media/.disabled", "");
    fx.write("stack/.env", "KEY=sample-secret-value\n");
    fx.write("stack/compose.auto.ingress.yml", "generated");
    fx.create()
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("sample-secret-value").not());
    let run = fx.run();
    assert_eq!(mode(&run), 0o700);
    assert_eq!(mode(&run.join("apps")), 0o700);
    for file in [
        "holo.tar.zst",
        "manifest.toml",
        "apps/media.tar.zst",
        "apps/library.tar.zst",
    ] {
        assert_eq!(mode(&run.join(file)), 0o600);
    }
    check_config_members(&run);
    assert_eq!(
        members(&run.join("apps/media.tar.zst")),
        [PathBuf::from("./"), PathBuf::from("data")]
    );
    let log = fx.log();
    assert_eq!(log.matches("import - holo-helper:empty").count(), 1);
    let exe = assert_cmd::cargo::cargo_bin!("holo")
        .canonicalize()
        .unwrap();
    let source = fx.path("data/media");
    let exe = exe.display();
    let source = source.display();
    let expected = format!(
        " --cap-add DAC_READ_SEARCH -v {source}:{source}:ro -v {exe}:{exe}:ro --entrypoint {exe} holo-helper:empty __helper archive {source} "
    );
    let line = log.lines().find(|line| line.contains(&expected)).unwrap();
    assert!(line.starts_with("run --rm -i --pull never --log-driver none --network none --read-only --user 0:0 --cap-drop ALL --security-opt no-new-privileges --label holo.helper=1 --name holo-helper-"), "{line}");
    assert!(!line.contains("backups"));
}

fn check_config_members(run: &Path) {
    let config = members(&run.join("holo.tar.zst"));
    for member in [
        "config/config.toml",
        "config/env.toml",
        "stacks/0/.holo-stack",
        "stacks/0/.env",
        "stacks/0/media/.disabled",
    ] {
        assert!(config.contains(&PathBuf::from(member)), "{config:?}");
    }
    assert!(!config.contains(&PathBuf::from("stacks/0/compose.auto.ingress.yml")));
}

#[test]
fn a_failed_app_leaves_a_final_run_with_other_archives() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.app("beta");
    fx.create()
        .env("FAKE_FAILED_APP", "alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("alpha failed"));
    let run = fx.run();
    assert!(!run.to_string_lossy().ends_with(".partial"));
    assert!(!run.join("apps/alpha.tar.zst").exists());
    assert!(run.join("apps/beta.tar.zst").is_file());
    let manifest = fs::read_to_string(run.join("manifest.toml")).unwrap();
    assert!(manifest.contains("status = \"failed\""), "{manifest}");
}

#[test]
fn a_dynamically_linked_helper_gets_a_static_release_hint() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create()
        .env("FAKE_STATIC_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("use the static release binary"));
}

#[test]
fn another_run_cannot_take_the_lock() {
    let fx = Fixture::new();
    let lock = fs::File::create(fx.path("config/backup.lock")).unwrap();
    lock.try_lock().unwrap();
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("a backup or restore is running"));
    assert!(!fx.path("backups").exists());
}

#[test]
fn a_backup_folder_inside_data_is_refused() {
    let fx = Fixture::new();
    let dir = fx.path("data/backups");
    fx.create()
        .env("HOLO_BACKUP_DIR", &dir)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("inside data_dir"));
    assert!(!dir.exists());
    assert!(!fx.path("config/backup.lock").exists());
}

#[test]
fn unreadable_stack_files_are_skipped() {
    let fx = Fixture::new();
    fx.write("stack/private", "");
    let path = fx.path("stack/private");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&path).is_ok() {
        return;
    }
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("stack/private"));
    let run = fx.run();
    assert!(!members(&run.join("holo.tar.zst")).contains(&PathBuf::from("stacks/0/private")));
    assert!(
        fs::read_to_string(run.join("manifest.toml"))
            .unwrap()
            .contains("stack/private")
    );
}

#[test]
fn backup_is_built_in_and_the_helper_is_hidden() {
    let fx = Fixture::new();
    fx.holo()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("backup").and(predicate::str::contains("__helper").not()));
    fx.create().assert().success();
    for name in ["backup", "restore"] {
        fx.holo()
            .args(["plugin", "add", name, "example/holo-plugin"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("built-in command"));
    }
}

#[test]
fn backup_merges_rules_keeps_empty_folders_and_warns_about_uncovered_mounts() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("stack/alpha/backup.toml", "exclude = [\"file-rule\"]\n");
    for path in ["file-rule", "label-rule/large", "option-rule", "kept"] {
        fx.write(&format!("data/alpha/{path}"), "data");
    }
    let data = fx.path("data");
    fx.write("stack/resolved.json", &format!(
        r#"{{"services":{{"web":{{"labels":{{"holo.backup.exclude":"label-rule/"}},"environment":{{"TOKEN":"sample-secret-value"}},"volumes":[{{"type":"bind","source":"{}/alpha"}},{{"type":"bind","source":"{}/uncovered"}},{{"type":"volume","source":"cache"}}]}}}}}}"#,
        data.display(), data.display()
    ));
    fx.create()
        .args(["--exclude", "option-rule"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("volume cache is not backed up"))
        .stderr(predicate::str::contains("is outside every app folder"))
        .stderr(predicate::str::contains("generated compose").not())
        .stderr(predicate::str::contains("sample-secret-value").not());
    let archive = fx.run().join("apps/alpha.tar.zst");
    let mut paths = members(&archive);
    paths.sort();
    assert_eq!(
        paths,
        ["./", "data", "kept", "label-rule"].map(PathBuf::from)
    );
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    for source in ["backup.toml", "holo.backup.exclude on web", "--exclude"] {
        assert!(manifest.contains(source), "{manifest}");
    }
}

#[test]
fn explicit_addresses_override_skip() {
    for explicit in [false, true] {
        let fx = Fixture::new();
        fx.app("alpha");
        fx.write("stack/alpha/backup.toml", "skip = true\n");
        let mut command = fx.create();
        if explicit {
            command.arg("media/alpha");
        }
        command
            .assert()
            .success()
            .stderr(predicate::str::contains(if explicit {
                "address overrides skip for alpha"
            } else {
                "skip app alpha"
            }));
        assert_eq!(fx.run().join("apps/alpha.tar.zst").exists(), explicit);
    }
}

#[test]
fn unknown_address_is_rejected_before_compose_or_backup_writes() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create()
        .arg("unregistered/alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "unknown app address `unregistered/alpha`",
        ));
    assert!(!fx.path("backups").exists());
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn an_unattributable_label_names_the_compose_service() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write(
        "stack/resolved.json",
        r#"{"services":{"web":{"labels":{"holo.backup.skip":"true"}}}}"#,
    );
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Compose service `web` must bind exactly one app folder",
        ));
    assert!(!fx.path("backups").exists());
}

#[test]
fn a_stack_that_does_not_resolve_uses_its_settings_file() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("stack/alpha/backup.toml", "exclude = [\"data\"]");
    fx.create()
        .env("FAKE_COMPOSE_FAILURE", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("could not resolve stack media"));
    assert_eq!(
        members(&fx.run().join("apps/alpha.tar.zst")),
        [PathBuf::from("./")]
    );
    assert!(
        fs::read_to_string(fx.run().join("manifest.toml"))
            .unwrap()
            .contains("labels_unread = true")
    );
}
