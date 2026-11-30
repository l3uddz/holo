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
  ps)
    case "$*" in
      *holo.helper=1*) if [ -f "$FAKE_ROOT/helpers" ]; then cat "$FAKE_ROOT/helpers"; fi ;;
      *-aq*) if [ -f "$FAKE_ROOT/existing" ]; then cat "$FAKE_ROOT/existing"; fi ;;
      *) if [ -f "$FAKE_ROOT/running" ]; then cat "$FAKE_ROOT/running"; fi ;;
    esac
    ;;
  inspect) cat "$FAKE_ROOT/inspected" ;;
  stop|start) : ;;
  kill)
    if [ -f "$FAKE_ROOT/$2.pid" ]; then kill -KILL "$(cat "$FAKE_ROOT/$2.pid")"; fi
    ;;
  image) test -f "$FAKE_ROOT/image" ;;
  import) cat >/dev/null; touch "$FAKE_ROOT/image" ;;
  run)
    if [ "$FAKE_STATIC_ERROR" = 1 ]; then
        echo 'exec /holo: no such file or directory' >&2
        exit 255
    fi
    while [ "$1" != --entrypoint ]; do
        if [ "$1" = --name ]; then name=$2; fi
        shift
    done
    exe=$2
    shift 3
    if [ "$FAKE_HANG" = 1 ] || [ "$FAKE_HANG_OP" = "$2" ]; then
        printf '%s\n' "$$" > "$FAKE_ROOT/$name.pid"
        touch "$FAKE_ROOT/ready"
        exec sleep 60
    fi
    if [ "$FAKE_EXTRACT_ERROR" = 1 ] && [ "$2" = extract ]; then
        echo 'test unpack failure' >&2
        exit 1
    fi
    if [ -n "$FAKE_FAILED_APP" ] && [ "${3##*/}" = "$FAKE_FAILED_APP" ]; then
        echo 'test archive failure' >&2
        exit 1
    fi
    exec "$exe" "$@"
    ;;
  *) exit 2 ;;
esac
"#;

const BTRFS: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_ROOT/btrfs.log"
case "$1 $2" in
  'subvolume snapshot')
    if [ "$FAKE_SNAPSHOT_ERROR" = 1 ]; then exit 1; fi
    mkdir "$FAKE_ROOT/snapshot-copy"
    cp -a "$4/." "$FAKE_ROOT/snapshot-copy"
    mv "$FAKE_ROOT/snapshot-copy" "$5"
    ;;
  'property set') : ;;
  'subvolume delete')
    if [ "$FAKE_DELETE_ERROR" = 1 ]; then exit 1; fi
    rm -rf -- "$3"
    ;;
  *) exit 2 ;;
esac
"#;

fn bin() -> &'static Path {
    static BIN: OnceLock<TempDir> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = TempDir::new().unwrap();
        executable(&dir.path().join("docker"), DOCKER);
        executable(&dir.path().join("btrfs"), BTRFS);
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

fn container_line(
    fx: &Fixture,
    id: &str,
    name: &str,
    folder: &str,
    network: &str,
    stop: &str,
) -> String {
    format!(
        "\"{id}\" \"/{name}\" [{{\"Type\":\"bind\",\"Source\":\"{}\",\"RW\":true}}] \"{network}\" {stop}\n",
        fx.path(folder).display(),
    )
}

fn stop_fixture() -> Fixture {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.write("running", "aa\nbb\ncc\ndd\n");
    let mounts = [
        container_line(&fx, "aa", "provider", "data/alpha", "bridge", "null"),
        container_line(&fx, "bb", "dependent", "other", "container:aa", "null"),
        container_line(&fx, "cc", "live", "data/alpha", "bridge", "\"false\""),
        container_line(&fx, "dd", "broad", "data", "bridge", "null"),
    ];
    fx.write("inspected", &mounts.concat());
    fx
}

fn check_stop_order(log: &str) {
    let stop_dependent = log.find("stop bb\n").unwrap();
    let stop_provider = log.find("stop aa\n").unwrap();
    let archive = log.find(" __helper archive ").unwrap();
    let start_provider = log.find("start aa\n").unwrap();
    let start_dependent = log.find("start bb\n").unwrap();
    assert!(stop_dependent < stop_provider && stop_provider < archive);
    assert!(archive < start_provider && start_provider < start_dependent);
}

#[test]
fn stops_dependents_before_providers_and_skips_opt_out_and_broad_binds() {
    let fx = stop_fixture();
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("binds all of data_dir"));
    let log = fx.log();
    check_stop_order(&log);
    assert!(!log.contains("stop cc\n"));
    assert!(!log.contains("stop dd\n"));
    assert!(!log.contains(".Config.Env"));
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn a_failed_helper_still_restarts_the_containers() {
    let fx = stop_fixture();
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    check_stop_order(&fx.log());
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn live_backup_does_not_stop_containers() {
    let fx = stop_fixture();
    fx.create().arg("--live").assert().success();
    let log = fx.log();
    assert!(!log.lines().any(|line| line.starts_with("inspect --format")));
    assert!(!log.contains("stop aa"));
    let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
    assert!(manifest.contains("mode = \"live\""));
}

#[test]
fn a_run_recovers_the_journal_and_sweeps_stale_helpers() {
    let fx = Fixture::new();
    fx.write(
        "config/backup-stopped",
        "app = 'alpha'\nids = ['aa', 'bb']\n",
    );
    fx.write("existing", "bb\n");
    fx.write("helpers", "1a\n");
    fx.create()
        .assert()
        .success()
        .stderr(predicate::str::contains("container aa no longer exists"));
    let log = fx.log();
    assert!(!log.contains("start aa"));
    assert!(log.find("start bb").unwrap() < log.find("kill 1a").unwrap());
    assert!(!fx.path("config/backup-stopped").exists());
}

#[test]
fn signals_kill_the_helper_and_restart_the_containers() {
    for signal in ["-INT", "-TERM"] {
        let fx = stop_fixture();
        let mut child = fx
            .create()
            .env("FAKE_HANG", "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        wait_for(&fx.path("ready"));
        assert!(
            Command::new("kill")
                .args([signal, &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(child.wait().unwrap().code(), Some(130));
        check_stop_order(&fx.log());
        assert!(!fx.path("config/backup-stopped").exists());
        assert!(fx.run().extension().is_some_and(|ext| ext == "partial"));
    }
}

fn wait_for(path: &Path) {
    for _ in 0..500 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(path.exists(), "{} did not appear", path.display());
}

#[test]
fn a_snapshot_is_shared_and_removed_even_when_an_app_fails() {
    for failed in [false, true] {
        let fx = stop_fixture();
        fx.app("beta");
        fx.write("data/.holo-snapshot-20260301T000000Z/old", "");
        let mut command = fx.create();
        command.env("HOLO_TEST_SNAPSHOT", "1");
        if failed {
            command.env("FAKE_FAILED_APP", "alpha");
        }
        command.assert().code(i32::from(failed));
        let log = fx.log();
        assert!(!log.contains("stop aa"));
        assert!(
            log.lines()
                .any(|line| line.contains("__helper archive") && line.contains(".holo-snapshot-"))
        );
        let btrfs = fs::read_to_string(fx.path("btrfs.log")).unwrap();
        assert_eq!(btrfs.matches("subvolume snapshot -r").count(), 1);
        assert_eq!(btrfs.matches("subvolume delete").count(), 2);
        assert!(!fs::read_dir(fx.path("data")).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".holo-snapshot-")
        }));
        let manifest = fs::read_to_string(fx.run().join("manifest.toml")).unwrap();
        assert!(manifest.contains("mode = \"snapshot\""));
    }
}

#[test]
fn a_failed_snapshot_falls_back_to_stopping() {
    let fx = stop_fixture();
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_SNAPSHOT_ERROR", "1")
        .assert()
        .success()
        .stderr(predicate::str::contains("snapshot failed"));
    check_stop_order(&fx.log());
}

#[test]
fn failed_snapshot_delete_leaves_a_finished_run_and_prints_both_commands() {
    let fx = stop_fixture();
    fx.create()
        .env("HOLO_TEST_SNAPSHOT", "1")
        .env("FAKE_DELETE_ERROR", "1")
        .assert()
        .code(1)
        .stderr(
            predicate::str::contains("btrfs property set -ts")
                .and(predicate::str::contains("btrfs subvolume delete")),
        );
    let path = fx.run();
    assert!(path.join("manifest.toml").is_file());
    assert!(!path.to_string_lossy().ends_with(".partial"));
}

#[test]
fn live_parallel_helpers_preserve_the_same_app_contents_as_serial_stops() {
    let stopped = Fixture::new();
    let live = Fixture::new();
    for app in ["alpha", "beta", "gamma", "delta"] {
        stopped.app(app);
        live.app(app);
    }
    stopped.create().assert().success();
    live.create().arg("--live").assert().success();
    for app in ["alpha", "beta", "gamma", "delta"] {
        let path = format!("apps/{app}.tar.zst");
        assert_eq!(
            regular_members(&stopped.run().join(&path)),
            regular_members(&live.run().join(&path))
        );
    }
}

fn regular_members(path: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    use std::io::Read as _;
    let file = fs::File::open(path).unwrap();
    let data = zstd::Decoder::new(file).unwrap();
    let mut archive = tar::Archive::new(data);
    let mut entries: Vec<_> = archive
        .entries()
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.header().entry_type().is_file())
        .map(|mut entry| {
            let path = entry.path().unwrap().into_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            (path, data)
        })
        .collect();
    entries.sort();
    entries
}

#[test]
fn ls_lists_finished_and_partial_runs_newest_first() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    fs::rename(fx.run(), fx.path("backups/20260101T000000Z")).unwrap();
    fx.create().assert().success();
    let complete = fs::read_dir(fx.path("backups"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name() != "20260101T000000Z")
        .unwrap()
        .path();
    fs::rename(complete, fx.path("backups/20260102T000000Z")).unwrap();
    fs::create_dir(fx.path("backups/20260103T000000Z.partial")).unwrap();
    let output = fx.holo().args(["backup", "ls"]).output().unwrap();
    output.clone().assert().success();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(lines.len(), 3);
    for (line, expected) in lines.iter().zip([
        "20260103T000000Z.partial  incomplete",
        "20260102T000000Z  complete  1 apps",
        "20260101T000000Z  failed: 1  1 apps",
    ]) {
        assert!(line.starts_with(expected), "{line}");
    }
}

#[test]
fn verify_reports_damage_and_refuses_a_newer_format() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().assert().success();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .success()
        .stdout("");
    let run = fx.run();
    fs::write(run.join("apps/alpha.tar.zst"), b"damaged").unwrap();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("alpha.tar.zst").and(predicate::str::contains("SHA-256")));
    fs::write(run.join("manifest.toml"), "format = 2\n").unwrap();
    fx.holo()
        .args(["backup", "verify"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("a newer holo wrote this run"));
}

#[test]
fn backup_dry_run_displays_its_plan_without_mutating_docker_or_btrfs() {
    for snapshot in [false, true] {
        let fx = stop_fixture();
        let mut cmd = fx.create();
        cmd.args(["--dry-run", "--exclude", "cache"])
            .env("HOLO_TEST_SNAPSHOT", if snapshot { "1" } else { "0" });
        cmd.assert()
            .success()
            .stdout("")
            .stderr(predicate::str::contains("bytes free"))
            .stderr(predicate::str::contains("exclude cache from --exclude"))
            .stderr(predicate::str::contains(if snapshot {
                "would take one read-only btrfs snapshot"
            } else {
                "stop container aa"
            }));
        let log = fx.log();
        assert!(
            !log.lines()
                .any(|line| line.starts_with("stop ") || line.starts_with("run "))
        );
        assert!(!fx.path("backups").exists());
        assert!(!fx.path("btrfs.log").exists());
    }
}

fn backed_up() -> Fixture {
    let fx = stop_fixture();
    fx.create().assert().success();
    fs::remove_file(fx.path("docker.log")).unwrap();
    fx
}

fn restore(fx: &Fixture) -> Command {
    let mut cmd = fx.holo();
    cmd.args(["restore", "latest"]);
    cmd
}

#[test]
fn restore_exchanges_app_data_and_restarts_even_opted_out_containers() {
    let fx = backed_up();
    fx.write("data/alpha/data", "changed after backup");
    restore(&fx)
        .arg("media/alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("old data is in"))
        .stderr(predicate::str::contains("holo docker up"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
    let old = replaced(&fx);
    assert_eq!(
        fs::read_to_string(old.join("data")).unwrap(),
        "changed after backup"
    );
    let log = fx.log();
    assert!(log.find("__helper extract").unwrap() < log.find("stop cc").unwrap());
    assert!(log.find("stop aa").unwrap() < log.find("__helper exchange").unwrap());
    assert!(log.find("__helper exchange").unwrap() < log.find("start aa").unwrap());
    assert!(log.find("start aa").unwrap() < log.find("start bb").unwrap());
}

fn replaced(fx: &Fixture) -> PathBuf {
    fs::read_dir(fx.path("data"))
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".alpha.replaced-")
        })
        .unwrap()
        .path()
}

#[test]
fn restore_can_discard_old_data_or_handle_a_missing_folder() {
    for missing in [false, true] {
        let fx = backed_up();
        if missing {
            fs::remove_dir_all(fx.path("data/alpha")).unwrap();
        }
        restore(&fx)
            .args(["--apps", "--discard-old"])
            .assert()
            .success();
        assert_eq!(
            fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
            "app data\n"
        );
        assert_eq!(fs::read_dir(fx.path("data")).unwrap().count(), 1);
    }
}

#[test]
fn restore_checks_every_archive_before_writing() {
    let fx = backed_up();
    fs::write(fx.run().join("apps/alpha.tar.zst"), "damaged").unwrap();
    fx.write("data/alpha/data", "keep");
    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("SHA-256 or size mismatch"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "keep"
    );
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn restore_refuses_unknown_apps_without_calling_docker() {
    let fx = backed_up();
    restore(&fx)
        .arg("unknown")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("app `unknown` was not in run"));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn restore_refuses_an_app_that_failed_in_the_run() {
    let fx = stop_fixture();
    fx.create().env("FAKE_FAILED_APP", "alpha").assert().code(1);
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("archive failed in this run"));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn restore_refuses_when_the_data_dir_has_too_little_space() {
    let fx = backed_up();
    let path = fx.run().join("manifest.toml");
    let mut input = fs::read_to_string(&path).unwrap();
    let start = input.rfind("bytes_read = ").unwrap() + "bytes_read = ".len();
    let end = start + input[start..].find('\n').unwrap();
    input.replace_range(start..end, "9223372036854775807");
    fs::write(path, input).unwrap();
    restore(&fx)
        .arg("alpha")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("not enough free space"));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn a_failed_unpack_keeps_the_live_app() {
    let fx = backed_up();
    fx.write("data/alpha/data", "keep");
    restore(&fx)
        .arg("alpha")
        .env("FAKE_EXTRACT_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("extract alpha"));
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "keep"
    );
    assert!(!fx.log().contains("stop aa"));
}

#[test]
fn restore_dry_run_prints_what_would_change_without_a_helper() {
    let fx = backed_up();
    fx.write("data/.alpha.restore-20260301T000000Z/file", "stale");
    restore(&fx)
        .args(["--apps", "--dry-run"])
        .assert()
        .success()
        .stderr(predicate::str::contains("existing restore folder"))
        .stderr(predicate::str::contains("move the old app folder"))
        .stderr(predicate::str::contains("stop container aa"));
    assert!(!fx.log().contains("__helper"));
    assert!(!fx.log().contains("stop aa"));
}

#[test]
fn restore_passes_the_target_owner_to_the_helper() {
    let fx = backed_up();
    restore(&fx)
        .arg("alpha")
        .env("HOLO_UID", "60001")
        .env("HOLO_GID", "60002")
        .env("FAKE_EXTRACT_ERROR", "1")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("remap UID"))
        .stderr(predicate::str::contains("to 60001"));
    assert!(
        fx.log()
            .lines()
            .any(|line| line.contains("__helper extract") && line.ends_with("60001 60002"))
    );
}

#[test]
fn restore_refuses_an_app_mount_point() {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    if !mounts
        .lines()
        .any(|line| line.split_whitespace().nth(4) == Some("/sys/fs/cgroup"))
    {
        return;
    }
    let fx = Fixture::new();
    fx.app("cgroup");
    fx.create().assert().success();
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .env("HOLO_DATA_DIR", "/sys/fs")
        .arg("cgroup")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "is a mount point or subvolume root",
        ));
    assert!(!fx.path("docker.log").exists());
}

#[test]
fn a_killed_restore_keeps_a_journal_and_reports_the_unfinished_folder() {
    let fx = backed_up();
    let mut child = restore(&fx)
        .arg("alpha")
        .env("FAKE_HANG_OP", "exchange")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&fx.path("ready"));
    child.kill().unwrap();
    child.wait().unwrap();
    recover_interrupted_restore(&fx);
}

fn recover_interrupted_restore(fx: &Fixture) {
    let data = fx.path("data");
    let staging = fs::read_dir(&data)
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".alpha.restore-")
        })
        .unwrap()
        .path();
    fs::rename(staging, data.join(".alpha.restore-20260201T000000Z")).unwrap();
    let logs = fx.log();
    let helper = logs
        .lines()
        .find(|line| line.contains("__helper exchange"))
        .unwrap()
        .split_whitespace()
        .find(|arg| arg.starts_with("holo-helper-"))
        .unwrap();
    let pid = fs::read_to_string(fx.path(&format!("{helper}.pid"))).unwrap();
    assert!(
        Command::new("kill")
            .args(["-KILL", pid.trim()])
            .status()
            .unwrap()
            .success()
    );
    assert!(fx.path("config/backup-stopped").is_file());
    fx.write("existing", "aa\nbb\ncc\n");
    restore(fx)
        .arg("alpha")
        .assert()
        .success()
        .stderr(predicate::str::contains("existing restore folder"))
        .stderr(predicate::str::contains("recovering containers for alpha"));
    assert!(!fx.path("config/backup-stopped").exists());
    assert!(data.join(".alpha.restore-20260201T000000Z").is_dir());
}

fn default_home_backup() -> Fixture {
    let fx = Fixture::new();
    let root = fx.0.path().display();
    fx.app("alpha");
    let stack = fx.path("source-home/holo/media");
    fs::create_dir_all(stack.parent().unwrap()).unwrap();
    fs::rename(fx.path("stack"), stack).unwrap();
    fx.write(
        "config/config.toml",
        &format!(
            "data_dir = \"{root}/data\"\nbackup_dir = \"{root}/backups\"\nuid = 55000\ngid = 55010\n[stacks]\nmedia = \"{root}/source-home/holo/media\"\n"
        ),
    );
    fs::set_permissions(
        fx.path("config/config.toml"),
        fs::Permissions::from_mode(0o400),
    )
    .unwrap();
    fx.create()
        .env("HOME", fx.path("source-home"))
        .assert()
        .success();
    fx
}

#[test]
fn new_host_restore_maps_default_stack_paths_and_writes_target_ids() {
    let fx = default_home_backup();
    fs::remove_dir_all(fx.path("data/alpha")).unwrap();
    let home = fx.path("target-home");
    let path = fx.path("target/config.toml");
    fx.holo()
        .arg("restore")
        .arg(fx.run())
        .env("HOLO_CONFIG", &path)
        .env("HOME", &home)
        .env("HOLO_UID", "55001")
        .env("HOLO_GID", "55011")
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains(
            "remap UID 55000 to 55001, GID 55010 to 55011",
        ))
        .stderr(predicate::str::contains("check these restored preferences"))
        .stderr(predicate::str::contains("sample-secret-value").not());
    let config = fs::read_to_string(&path).unwrap();
    let target = home.join("holo/media");
    assert!(config.contains(&target.display().to_string()));
    assert!(config.contains("uid = \"55001\""));
    assert!(config.contains("gid = \"55011\""));
    assert!(target.join("alpha/compose.yml").is_file());
    assert!(!target.join("compose.auto.yml").exists());
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&path.with_file_name("env.toml")), 0o600);
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "app data\n"
    );
}

#[test]
fn config_only_skips_identical_files_and_leaves_app_data() {
    let fx = Fixture::new();
    fx.app("alpha");
    let path = fx.path("config/config.toml");
    let config = fs::read(&path).unwrap();
    fx.create().assert().success();
    fx.write("data/alpha/data", "changed");
    fs::remove_file(fx.path("docker.log")).unwrap();
    restore(&fx)
        .arg("--config")
        .assert()
        .success()
        .stderr(predicate::str::contains("skip identical"));
    assert_eq!(fs::read(path).unwrap(), config);
    assert_eq!(
        fs::read_to_string(fx.path("data/alpha/data")).unwrap(),
        "changed"
    );
    assert!(!fx.log().contains("__helper"));
}

#[test]
fn different_config_is_refused_then_kept_aside_on_request() {
    let fx = Fixture::new();
    fx.app("alpha");
    fx.create().assert().success();
    let config_path = fx.path("config/config.toml");
    let archived = fs::read_to_string(&config_path).unwrap();
    let changed = format!("hostname = \"new-host\"\n{archived}");
    fs::write(&config_path, &changed).unwrap();
    fx.write("stack/alpha/compose.yml", "services: {}\n# local edit\n");
    restore(&fx)
        .arg("--config")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("differs; use --overwrite-config"));
    assert_eq!(fs::read_to_string(&config_path).unwrap(), changed);
    restore(&fx)
        .args(["--config", "--overwrite-config"])
        .assert()
        .success();
    assert!(
        !fs::read_to_string(&config_path)
            .unwrap()
            .contains("new-host")
    );
    let old = replaced_path(&fx.path("config"), "config.toml");
    assert_eq!(fs::read_to_string(old).unwrap(), changed);
    let old_stack = replaced_path(fx.0.path(), "stack");
    assert!(
        fs::read_to_string(old_stack.join("alpha/compose.yml"))
            .unwrap()
            .contains("# local edit")
    );
}

fn replaced_path(dir: &Path, name: &str) -> PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{name}.replaced-"))
        })
        .unwrap()
        .path()
}

#[test]
fn backup_without_home_requires_a_backup_dir() {
    let fx = Fixture::new();
    fx.write("config/config.toml", "");
    fx.create()
        .assert()
        .code(1)
        .stderr(predicate::str::contains("set backup_dir"));
    assert!(!fx.path("backups").exists());
}

#[test]
fn a_config_dry_run_does_not_write_to_the_target() {
    let fx = default_home_backup();
    let path = fx.path("target/config.toml");
    fx.holo()
        .arg("restore")
        .arg(fx.run())
        .args(["--config", "--dry-run"])
        .env("HOLO_CONFIG", &path)
        .env("HOME", fx.path("target-home"))
        .assert()
        .success()
        .stderr(predicate::str::contains("write"))
        .stderr(predicate::str::contains("sample-secret-value").not());
    assert!(!path.exists());
    assert!(!fx.path("target-home").exists());
}
